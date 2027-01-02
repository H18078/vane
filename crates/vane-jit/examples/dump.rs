// Dump the trampoline header to a file for inspection with objdump.

use vane_host::map_jit;
use vane_jit::tramp::emit_header;

fn main() {
    extern "C" fn dummy() -> u64 {
        0
    }
    let r = map_jit(1 << 20).expect("map_jit");
    emit_header(r, dummy as *const () as usize).expect("emit_header");
    // SAFETY: the write alias is valid for `r.size()` bytes; 0x600 is the
    // header area below OFF_BLOCKS.
    let bytes = unsafe { std::slice::from_raw_parts(r.write(), 0x600) };
    std::fs::write("/tmp/tramp.bin", bytes).expect("write /tmp/tramp.bin");
}
