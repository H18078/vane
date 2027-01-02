// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! vane's arm64-to-arm64 JIT: an instruction classifier, a block translator,
//! a software TLB, and the dispatcher around them.

pub mod decode;
pub mod enc;
pub mod engine;
pub mod fxhash;
pub mod slow;
pub mod state;
pub mod tramp;
pub mod translate;

pub use engine::{Engine, Flow, Hooks, RunResult, SyscallOut, TlbAction};
pub use state::CpuState;
