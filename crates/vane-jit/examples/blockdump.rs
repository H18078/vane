// Debugging aid: translate one block of a static ELF and dump the generated
// host code for inspection with:
//   objdump -D -b binary -m aarch64 <out>
//
//   usage: blockdump <elf> <pc-hex> [out]

use vane_core::elf::load_elf;
use vane_core::space::AddressSpace;
use vane_jit::translate::translate;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 3 {
        eprintln!("usage: blockdump <elf> <pc-hex> [out]");
        std::process::exit(2);
    }
    let image = std::fs::read(&args[1]).expect("read elf");
    let pc = u64::from_str_radix(args[2].trim_start_matches("0x"), 16).expect("hex pc");
    let out = args.get(3).cloned().unwrap_or("/tmp/vane_block.bin".into());
    let mut space = AddressSpace::new(128 << 20).expect("space");
    load_elf(&mut space, &image).expect("load elf");
    let b = translate(&mut space, pc, 0x1000, 1 << 20).expect("translate");
    let mut bytes = Vec::new();
    for w in b.fast.iter().chain(b.cold.iter()) {
        bytes.extend_from_slice(&w.to_le_bytes());
    }
    std::fs::write(&out, bytes).expect("write");
    println!(
        "fast={} cold={} sites={} total={} desc_off={}",
        b.fast.len(),
        b.cold.len(),
        b.sites.len(),
        b.total,
        b.desc_off
    );
}
