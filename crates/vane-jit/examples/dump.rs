use vane_host::JitRegion;
use vane_jit::tramp::emit_header;
fn main() {
    let mut buf = vec![0u8; 1 << 20];
    let p = buf.as_mut_ptr();
    let r = JitRegion {
        exec: p,
        write: p,
        size: 1 << 20,
    };
    extern "C" fn dummy() -> u64 {
        0
    }
    emit_header(r, dummy as usize).unwrap();
    std::fs::write("/tmp/tramp.bin", &buf[..0x600]).unwrap();
}
