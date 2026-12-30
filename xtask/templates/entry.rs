// Standalone x64 startup probe. Guest addresses never become host pointers.
#![forbid(unsafe_code)]
#[cfg(not(target_arch = "x86_64"))]
compile_error!("compile with --target x86_64-pc-windows-msvc");

const STACK_BASE: u32 = 0x100000;
// Deterministic guest version for the startup probe (6.2, build 9200).
const VERSION: u32 = (9200 << 16) | (2 << 8) | 6;

#[derive(Debug, Default)]
struct Cpu {
    eax: u32,
    ebx: u32,
    ecx: u32,
    edx: u32,
    esi: u32,
    edi: u32,
    ebp: u32,
    esp: u32,
    eip: u32,
    seh: u32,
    flags: u32,
    stack: Vec<u8>,
    globals: std::collections::BTreeMap<u32, u32>,
    version: u32,
}

impl Cpu {
    fn store(&mut self, address: u32, value: u32) {
        let offset = address.checked_sub(STACK_BASE).expect("below guest stack") as usize;
        self.stack[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }

    fn push(&mut self, value: u32) {
        self.esp = self.esp.wrapping_sub(4);
        self.store(self.esp, value);
    }

    fn get_version(&mut self, resume: u32) {
        self.push(resume);
        self.eax = self.version;
        self.esp = self.esp.wrapping_add(4);
        self.eip = resume;
    }

    // Set SF/ZF/PF and clear CF/OF. Use zero for undefined AF.
    fn logic(&mut self, sum: u32) -> u32 {
        self.flags = (self.flags & !0x8d5)
            | (u32::from((sum as u8).count_ones() % 2 == 0) << 2)
            | (u32::from(sum == 0) << 6)
            | ((sum >> 31) << 7);
        sum
    }

    fn add(&mut self, lhs: u32, rhs: u32) -> u32 {
        let (sum, carry) = lhs.overflowing_add(rhs);
        let overflow = (!(lhs ^ rhs) & (lhs ^ sum)) >> 31;
        self.logic(sum);
        self.flags |= u32::from(carry) | ((lhs ^ rhs ^ sum) & 0x10) | (overflow << 11);
        sum
    }

    fn shift(&mut self, value: u32, count: u8, left: bool) -> u32 {
        let n = count & 31;
        if n == 0 {
            return value;
        }
        let (result, carry) = if left {
            (value << n, (value >> (32 - n)) & 1)
        } else {
            (value >> n, (value >> (n - 1)) & 1)
        };
        self.logic(result);
        self.flags |= carry;
        if n == 1 {
            self.flags |= ((value ^ result) >> 31) << 11;
        }
        result
    }
}

fn run(version: u32) -> Cpu {
    let mut cpu = Cpu {
        version,
        esp: STACK_BASE + 0x10000,
        stack: vec![0; 0x10000],
        seh: u32::MAX,
        flags: 0x202,
        ..Cpu::default()
    };
    entry(std::hint::black_box(&mut cpu));
    cpu
}

fn main() {
    let cpu = run(VERSION);
    println!("guest writes: {:#x?}", cpu.globals);
    println!(
        "eip={:#010x} esp={:#010x} ebp={:#010x} seh={:#010x} flags={:#x}",
        cpu.eip, cpu.esp, cpu.ebp, cpu.seh, cpu.flags
    );
    println!(
        "eax={:x} ebx={:x} ecx={:x} edx={:x} esi={:x} edi={:x}",
        cpu.eax, cpu.ebx, cpu.ecx, cpu.edx, cpu.esi, cpu.edi
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    // Expected guest state for the Japanese PC edition with the synthetic stack above.
    #[test]
    fn japanese_startup() {
        let cpu = run(VERSION);
        assert_eq!(cpu.eip, 0x004a_1689);
        assert_eq!(cpu.esp, STACK_BASE + 0xff78);
        assert_eq!(cpu.ebp, STACK_BASE + 0xfffc);
        assert_eq!(cpu.seh, STACK_BASE + 0xffec);
        assert_eq!(cpu.flags, 0x206);
        assert_eq!((cpu.eax, cpu.ecx, cpu.edx), (9200, 0x602, 2));
        assert_eq!(&cpu.stack[0xffec..0xfff0], &u32::MAX.to_le_bytes());
        assert_eq!(
            &cpu.stack[0xffe4..0xffe8],
            &(STACK_BASE + 0xff88).to_le_bytes()
        );
        // HeapCreate options, initial size, maximum size, and caller's return address.
        for (word, expected) in
            cpu.stack[0xff78..0xff88]
                .chunks_exact(4)
                .zip([1u32, 4096, 0, 0x0049_d02c])
        {
            assert_eq!(word, expected.to_le_bytes());
        }
    }

    #[test]
    fn guest_version_is_split_into_crt_globals() {
        for version in [VERSION, 0x1234_abcd, 0] {
            let cpu = run(version);
            let major = version & 255;
            let minor = (version >> 8) & 255;
            assert_eq!(cpu.globals[&0x8648dc], major);
            assert_eq!(cpu.globals[&0x8648e0], minor);
            assert_eq!(cpu.globals[&0x8648d8], (major << 8) | minor);
            assert_eq!(cpu.globals[&0x8648d4], version >> 16);
        }
    }

    #[test]
    fn arithmetic_flags() {
        let mut cpu = Cpu::default();
        assert_eq!(cpu.add(u32::MAX, 1), 0);
        assert_eq!(cpu.flags, 0x55);
        assert_eq!(cpu.shift(1, 32, true), 1);
        assert_eq!(cpu.flags, 0x55);
        assert_eq!(cpu.shift(0x8000_0001, 1, false), 0x4000_0000);
        assert_eq!(cpu.flags, 0x805);
        assert_eq!(cpu.shift(0x4000_0000, 1, true), 0x8000_0000);
        assert_eq!(cpu.flags, 0x884);
    }
}
