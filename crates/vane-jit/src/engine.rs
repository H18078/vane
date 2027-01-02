// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The dispatcher: finds or translates a block, enters it through the
//! trampoline, and handles the exit reason it comes back with.

use crate::slow::{vane_slow_helper, SiteDesc};
use crate::state::*;
use crate::tramp::{emit_header, OFF_BLOCKS};
use crate::translate::{translate, TransErr};
use std::collections::HashMap;
use vane_core::space::AddressSpace;
use vane_host::{flush_icache, JitRegion};

pub enum Flow {
    Continue,
    Exit(i32),
    Error(String),
}

pub enum SyscallOut {
    /// The syscall's return value (goes into X0).
    Ret(i64),
    Flow(Flow),
}

/// A change to the guest's address space made by a syscall; the dispatcher
/// applies it before the next block runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TlbAction {
    None,
    FlushAll,
    InvalidatePage(u64),
}

/// What the ABI layer provides to the dispatcher.
pub trait Hooks {
    fn syscall(
        &mut self,
        cpu: &mut CpuState,
        space: &mut AddressSpace,
        nr: u64,
        args: [u64; 6],
    ) -> SyscallOut;
    /// Emulate one instruction the translator exited on (system registers,
    /// cache maintenance, BRK). `pc` is the instruction's address.
    fn system(&mut self, cpu: &mut CpuState, space: &mut AddressSpace, insn: u32, pc: u64) -> Flow;
    /// A guest memory fault that reached the dispatcher.
    fn fault(&mut self, cpu: &CpuState) -> Flow;
    /// An instruction the translator does not know.
    fn unsupported(&mut self, _cpu: &CpuState, _pc: u64, insn: u32) -> Flow {
        Flow::Error(format!("unsupported instruction {:#010x}", insn))
    }
    /// A TLB / translation change requested by the last syscall.
    fn take_tlb_action(&mut self) -> TlbAction {
        TlbAction::None
    }
}

pub enum RunResult {
    Exited(i32),
    Error(String),
}

const JCACHE: usize = 65536;

#[derive(Clone, Copy, Default)]
struct JEntry {
    pc: u64,
    entry: u64,
}

pub struct Engine {
    region: JitRegion,
    bump: usize,
    blocks: HashMap<u64, u64>,
    pages: HashMap<u64, Vec<u64>>,
    jcache: Vec<JEntry>,
    ctx: ThreadContext,
}

impl Engine {
    pub fn new(region: JitRegion) -> Result<Engine, String> {
        emit_header(region, vane_slow_helper as *const () as usize).map_err(|s| s.to_string())?;
        Ok(Engine {
            region,
            bump: OFF_BLOCKS,
            blocks: HashMap::new(),
            pages: HashMap::new(),
            jcache: vec![JEntry::default(); JCACHE],
            ctx: ThreadContext::new(),
        })
    }

    /// The guest CPU state. Not available while `run` is executing.
    pub fn state(&mut self) -> &mut CpuState {
        // SAFETY: `&mut self` gives exclusive access to the engine, so no
        // other reference to the context's state can exist and no translated
        // code is running.
        unsafe { self.ctx.state_mut() }
    }

    /// The guest CPU state, shared.
    pub fn state_ref(&self) -> &CpuState {
        // SAFETY: `&self` means no `&mut CpuState` is outstanding (the only
        // way to run translated code needs `&mut self`).
        unsafe { self.ctx.state_ref() }
    }

    /// Drop every translated block and empty the TLB. Call after the guest's
    /// address space changed (mmap family, mprotect, ...).
    pub fn flush_translations(&mut self) {
        self.blocks.clear();
        self.pages.clear();
        self.jcache_clear();
        self.ctx.tlb_flush();
    }

    /// Drop the blocks of one guest page and empty the TLB (ic ivau, mprotect).
    pub fn invalidate_page(&mut self, addr: u64) {
        let page = addr >> 12;
        if let Some(pcs) = self.pages.remove(&page) {
            for pc in pcs {
                self.blocks.remove(&pc);
            }
        }
        self.jcache_clear();
        self.ctx.tlb_flush();
    }

    fn jcache_clear(&mut self) {
        for e in self.jcache.iter_mut() {
            *e = JEntry::default();
        }
    }

    fn reset_code(&mut self) {
        self.bump = OFF_BLOCKS;
        self.blocks.clear();
        self.pages.clear();
        self.jcache_clear();
        self.ctx.tlb_flush();
    }

    /// Enter translated code through the region's trampoline.
    ///
    /// # Safety
    /// `entry` must be the exec address of a translated block in this
    /// engine's region (or the region's trampoline offset).
    unsafe fn enter(&self, entry: u64) -> u64 {
        // SAFETY: the region starts with the trampoline emitted by
        // `tramp::emit_header`, which has the signature
        // `extern "C" fn(*mut CpuState, u64) -> u64`.
        let f: extern "C" fn(*mut CpuState, u64) -> u64 =
            unsafe { std::mem::transmute(self.region.exec()) };
        f(self.ctx.state(), entry)
    }

    pub fn run(&mut self, space: &mut AddressSpace, hooks: &mut dyn Hooks) -> RunResult {
        // SAFETY: no translated code is running yet and the engine owns the
        // context exclusively.
        let mut pc = unsafe { (*self.ctx.state()).pc };
        loop {
            let entry = match self.block_for(space, pc) {
                Ok(e) => e,
                Err(TransErr::Fault(f)) => {
                    // SAFETY: no translated code is running; `&mut self`
                    // gives exclusive access to the context.
                    let st = unsafe { self.ctx.state_mut() };
                    st.pc = pc;
                    st.exit_extra = f.addr;
                    st.exit_extra2 = f.access as u64;
                    let flow = hooks.fault(st);
                    match flow_result(flow) {
                        Some(r) => return r,
                        None => return RunResult::Error("fault handler continued".into()),
                    }
                }
                Err(TransErr::Unsupported { pc: p, insn }) => {
                    let flow = hooks.unsupported(self.state_ref(), p, insn);
                    return match flow_result(flow) {
                        Some(r) => r,
                        None => RunResult::Error("unsupported handler continued".into()),
                    };
                }
                Err(TransErr::RegionFull) => return RunResult::Error("JIT region is full".into()),
            };
            // `host_ctx` is the guest's `AddressSpace`. It is re-derived from
            // `space` right before every entry, because using `&mut space`
            // afterwards (hooks, translation) invalidates pointers cast from
            // earlier borrows. While translated code runs, nothing else
            // touches `space`, so the slow-path helper may reborrow it.
            // SAFETY: no translated code is running; `&mut self` is exclusive.
            unsafe {
                (*self.ctx.state()).host_ctx = space as *mut AddressSpace as u64;
            }
            // SAFETY: `entry` came from `block_for`, i.e. points into this
            // engine's own region.
            let reason = unsafe { self.enter(entry) };
            let next_pc;
            {
                // SAFETY: translated code has returned; `&mut self` is
                // exclusive, and hooks get `st` only for the call.
                let st = unsafe { self.ctx.state_mut() };
                match reason {
                    EXIT_BRANCH => next_pc = st.pc,
                    EXIT_SYSCALL => {
                        let nr = st.x[8];
                        let args = [st.x[0], st.x[1], st.x[2], st.x[3], st.x[4], st.x[5]];
                        match hooks.syscall(st, space, nr, args) {
                            SyscallOut::Ret(v) => {
                                st.x[0] = v as u64;
                                next_pc = st.pc;
                            }
                            SyscallOut::Flow(f) => match flow_result(f) {
                                Some(r) => return r,
                                None => next_pc = st.pc,
                            },
                        }
                    }
                    EXIT_SYSTEM => {
                        let insn = st.exit_extra as u32;
                        let p = st.pc;
                        match hooks.system(st, space, insn, p) {
                            Flow::Continue => {
                                st.pc = p.wrapping_add(4);
                                next_pc = st.pc;
                            }
                            other => {
                                return flow_result(other).unwrap_or_else(|| {
                                    RunResult::Error("system handler continued".into())
                                })
                            }
                        }
                    }
                    EXIT_FAULT => {
                        let flow = hooks.fault(st);
                        return flow_result(flow)
                            .unwrap_or_else(|| RunResult::Error("fault handler continued".into()));
                    }
                    EXIT_UNSUPPORTED => {
                        return RunResult::Error(format!(
                            "unsupported instruction at {:#x}",
                            st.pc
                        ));
                    }
                    other => return RunResult::Error(format!("bad exit reason {}", other)),
                }
            }
            self.apply_tlb_action(hooks);
            pc = next_pc;
        }
    }

    fn apply_tlb_action(&mut self, hooks: &mut dyn Hooks) {
        loop {
            match hooks.take_tlb_action() {
                TlbAction::None => break,
                TlbAction::FlushAll => self.flush_translations(),
                TlbAction::InvalidatePage(a) => self.invalidate_page(a),
            }
        }
    }

    fn block_for(&mut self, space: &mut AddressSpace, pc: u64) -> Result<u64, TransErr> {
        let idx = jhash(pc);
        let je = self.jcache[idx];
        if je.pc == pc && je.entry != 0 {
            return Ok(je.entry);
        }
        if let Some(&e) = self.blocks.get(&pc) {
            self.jcache[idx] = JEntry { pc, entry: e };
            return Ok(e);
        }
        let mut attempt = 0;
        loop {
            let off = self.bump;
            match translate(space, pc, off, self.region.size()) {
                Ok(out) => {
                    // SAFETY: `off` is below the region size and `exec` is
                    // the executable base of the same mapping.
                    let entry = unsafe { self.region.exec().add(off) } as u64;
                    // SAFETY: `translate` guarantees `off + total <= size`,
                    // and the write alias maps the same bytes as `exec`.
                    unsafe {
                        let base = self.region.write().add(off);
                        let mut p = base as *mut u32;
                        for w in out.fast.iter().chain(out.cold.iter()) {
                            p.write_unaligned(*w);
                            p = p.add(1);
                        }
                        let desc_base = base.add(out.desc_off);
                        for (i, s) in out.sites.iter().enumerate() {
                            let d = SiteDesc {
                                insn: s.insn,
                                kind: 0,
                                guest_pc: s.guest_pc,
                                retry: entry + (s.retry_idx * 4) as u64,
                                done: entry + (s.done_idx * 4) as u64,
                            };
                            (desc_base.add(i * 32) as *mut SiteDesc).write_unaligned(d);
                        }
                    }
                    // SAFETY: `off` is inside the region, see above.
                    flush_icache(unsafe { self.region.exec().add(off) }, out.total);
                    self.bump = off + out.total;
                    self.blocks.insert(pc, entry);
                    self.pages.entry(pc >> 12).or_default().push(pc);
                    self.jcache[idx] = JEntry { pc, entry };
                    return Ok(entry);
                }
                Err(TransErr::RegionFull) => {
                    if attempt == 0 && off > OFF_BLOCKS {
                        attempt += 1;
                        self.reset_code();
                        continue;
                    }
                    return Err(TransErr::RegionFull);
                }
                Err(e) => return Err(e),
            }
        }
    }
}

fn flow_result(f: Flow) -> Option<RunResult> {
    match f {
        Flow::Continue => None,
        Flow::Exit(c) => Some(RunResult::Exited(c)),
        Flow::Error(e) => Some(RunResult::Error(e)),
    }
}

fn jhash(pc: u64) -> usize {
    ((pc >> 2).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 48) as usize & (JCACHE - 1)
}
