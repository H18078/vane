// Debugging aid: decode every instruction word in a range of an ELF image
// and print the classification, flagging anything not handled as Simple or
// a known translated kind.
//
//   usage: deccheck <elf> <start-hex> <end-hex>

use vane_core::elf::load_elf;
use vane_core::space::AddressSpace;
use vane_jit::decode::{decode, Kind};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let image = std::fs::read(&args[1]).expect("read elf");
    let start = u64::from_str_radix(args[2].trim_start_matches("0x"), 16).expect("start");
    let end = u64::from_str_radix(args[3].trim_start_matches("0x"), 16).expect("end");
    let mut space = AddressSpace::new(64 << 20).expect("space");
    load_elf(&mut space, &image).expect("load elf");
    let mut pc = start;
    while pc < end {
        let w = space.fetch_insn(pc).unwrap_or(0);
        let k = decode(w);
        let what = match &k {
            Kind::Simple(_) => "simple".to_string(),
            Kind::Mem(_) => "mem".to_string(),
            other => format!("{:?}", other),
        };
        println!("{:08x}: {:08x}  {}", pc, w, what);
        pc += 4;
    }
}
