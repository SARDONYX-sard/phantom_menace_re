//! First AOT translation unit. Only numeric operands and known register names
//! enter the generated Rust. Never splice strings from the disc into source.

use std::fmt::Write;

use iced_x86::{Code, Decoder, DecoderOptions, Instruction, OpKind, Register};
use pmre_pe::{ImportName, PeImage, Section};

use super::Result;

pub fn entry(pe: &PeImage<'_>) -> Result<String> {
    let mut ip = pe
        .image_base
        .checked_add(pe.entry_rva)
        .ok_or("entry overflow")?;
    let mut body = String::new();
    // Bound translation even if an input contains recursive calls.
    for _ in 0..32 {
        let rva = ip.checked_sub(pe.image_base).ok_or("target below image")?;
        if !pe.section_for_rva(rva).is_some_and(Section::is_executable) {
            return Err(format!("non-executable target {ip:#x}").into());
        }
        let (block, exit) = translate(pe.bytes_at_rva(rva)?, ip, |addr| {
            let Some(offset) = addr.checked_sub(pe.image_base) else {
                return false;
            };
            pe.section_for_rva(offset).is_some_and(|s| {
                s.characteristics & Section::WRITE != 0
                    && offset
                        .checked_sub(s.virtual_address)
                        .and_then(|d| d.checked_add(4))
                        .is_some_and(|end| end <= s.mapped_size())
            })
        })?;
        body.push_str(&block);
        match exit {
            Exit::Direct(target) => ip = target,
            Exit::Import { slot, resume } => {
                let (dll, import) = pe
                    .imports
                    .iter()
                    .find_map(|dll| {
                        dll.imports
                            .iter()
                            .find(|i| pe.image_base.checked_add(i.iat_rva) == Some(slot))
                            .map(|i| (&dll.dll, &i.name))
                    })
                    .ok_or_else(|| format!("unresolved import slot {slot:#x}"))?;
                if dll.eq_ignore_ascii_case("kernel32.dll")
                    && matches!(import, ImportName::Name { name, .. } if name == "GetVersion")
                {
                    writeln!(body, "    cpu.get_version({resume:#x});")?;
                    ip = resume;
                    continue;
                }
                eprintln!("Stopping before {dll}!{import} ({slot:#010x})");
                return Ok(format!(
                    "{}\nfn entry(cpu: &mut Cpu) {{\n{body}}}\n",
                    include_str!("../templates/entry.rs")
                ));
            }
        }
    }
    Err("startup exceeded 32 blocks".into())
}

#[derive(Debug, PartialEq)]
enum Exit {
    Direct(u32),
    Import { slot: u32, resume: u32 },
}

fn absolute(i: &Instruction) -> bool {
    i.op0_kind() == OpKind::Memory
        && i.memory_base() == Register::None
        && i.memory_index() == Register::None
}

fn reg(r: Register) -> Result<&'static str> {
    Ok(match r {
        Register::EAX => "eax",
        Register::EBX => "ebx",
        Register::ECX => "ecx",
        Register::EDX => "edx",
        Register::ESI => "esi",
        Register::EDI => "edi",
        Register::ESP => "esp",
        Register::EBP => "ebp",
        _ => return Err(format!("unsupported register {r:?}").into()),
    })
}

fn translate(bytes: &[u8], ip: u32, writable: impl Fn(u32) -> bool) -> Result<(String, Exit)> {
    let decoder = Decoder::with_ip(32, bytes, u64::from(ip), DecoderOptions::NONE);
    let mut body = String::new();
    for i in decoder.into_iter().take(256) {
        let disp = i.memory_displacement32();
        let segment = i.segment_prefix();
        let plain = segment == Register::None;
        let fs_head = segment == Register::FS
            && disp == 0
            && i.memory_index() == Register::None
            && i.memory_base() == Register::None;
        match i.code() {
            Code::Push_r32 => writeln!(body, "    cpu.push(cpu.{});", reg(i.op0_register())?)?,
            Code::Pushd_imm8 | Code::Pushd_imm32 => {
                let n = if i.code() == Code::Pushd_imm8 {
                    i.immediate8to32().cast_unsigned()
                } else {
                    i.immediate32()
                };
                writeln!(body, "    cpu.push({n:#x});")?;
            }
            Code::Mov_r32_rm32 if i.op1_kind() == OpKind::Register => {
                writeln!(
                    body,
                    "    cpu.{} = cpu.{};",
                    reg(i.op0_register())?,
                    reg(i.op1_register())?
                )?;
            }
            Code::Mov_EAX_moffs32 if fs_head => writeln!(body, "    cpu.eax = cpu.seh;")?,
            Code::Mov_rm32_r32 if fs_head && absolute(&i) => {
                writeln!(body, "    cpu.seh = cpu.{};", reg(i.op1_register())?)?;
            }
            Code::Mov_rm32_r32
                if plain
                    && i.op0_kind() == OpKind::Memory
                    && i.memory_base() == Register::EBP
                    && i.memory_index() == Register::None =>
            {
                writeln!(
                    body,
                    "    cpu.store(cpu.ebp.wrapping_add({disp:#x}), cpu.{});",
                    reg(i.op1_register())?
                )?;
            }
            Code::Mov_rm32_r32 | Code::Mov_moffs32_EAX if plain && absolute(&i) => {
                if !writable(disp) {
                    return Err(format!("invalid global write at {disp:#x}").into());
                }
                writeln!(
                    body,
                    "    cpu.globals.insert({disp:#x}, cpu.{});",
                    reg(i.op1_register())?
                )?;
            }
            Code::Mov_r8_rm8
                if i.op0_register() == Register::DL && i.op1_register() == Register::AH =>
            {
                writeln!(
                    body,
                    "    cpu.edx = (cpu.edx & !0xff) | ((cpu.eax >> 8) & 0xff);"
                )?;
            }
            Code::Add_rm32_imm8 | Code::And_rm32_imm32 if i.op0_kind() == OpKind::Register => {
                let dst = reg(i.op0_register())?;
                if i.code() == Code::Add_rm32_imm8 {
                    writeln!(
                        body,
                        "    cpu.{dst} = cpu.add(cpu.{dst}, {:#x});",
                        i.immediate8to32().cast_unsigned()
                    )?;
                } else {
                    writeln!(
                        body,
                        "    cpu.{dst} = cpu.logic(cpu.{dst} & {:#x});",
                        i.immediate32()
                    )?;
                }
            }
            Code::Xor_r32_rm32 | Code::Add_r32_rm32 if i.op1_kind() == OpKind::Register => {
                let dst = reg(i.op0_register())?;
                let src = reg(i.op1_register())?;
                if i.code() == Code::Xor_r32_rm32 {
                    writeln!(body, "    cpu.{dst} = cpu.logic(cpu.{dst} ^ cpu.{src});")?;
                } else {
                    writeln!(body, "    cpu.{dst} = cpu.add(cpu.{dst}, cpu.{src});")?;
                }
            }
            Code::Shl_rm32_imm8 | Code::Shr_rm32_imm8 if i.op0_kind() == OpKind::Register => {
                let dst = reg(i.op0_register())?;
                let left = i.code() == Code::Shl_rm32_imm8;
                writeln!(
                    body,
                    "    cpu.{dst} = cpu.shift(cpu.{dst}, {}, {left});",
                    i.immediate8()
                )?;
            }
            Code::Call_rel32_32 => {
                writeln!(body, "    cpu.push({:#x});", i.next_ip32())?;
                return Ok((body, Exit::Direct(i.near_branch32())));
            }
            Code::Call_rm32 if plain && absolute(&i) => {
                writeln!(body, "    cpu.eip = {:#x};", i.ip32())?;
                return Ok((
                    body,
                    Exit::Import {
                        slot: disp,
                        resume: i.next_ip32(),
                    },
                ));
            }
            _ => return Err(format!("unsupported {:?} at {:#x}", i.code(), i.ip()).into()),
        }
    }
    Err("no call within startup block".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signed_push_and_stop_before_call() {
        let (body, exit) = translate(&[0x6a, 0x80, 0xff, 0x15, 4, 3, 2, 1, 0xcc], 0x1000, |_| {
            false
        })
        .unwrap();
        assert_eq!(
            exit,
            Exit::Import {
                slot: 0x01020304,
                resume: 0x1008
            }
        );
        assert_eq!(body, "    cpu.push(0xffffff80);\n    cpu.eip = 0x1002;\n");
    }

    #[test]
    fn rejects_unknown_control_flow_and_truncation() {
        assert!(translate(&[0xff, 0xd0], 0, |_| false).is_err());
        assert!(translate(&[0x68], 0, |_| false).is_err());
        assert!(translate(&[0x55], 0, |_| false).is_err());
    }

    #[test]
    fn checked_store_and_relative_call() {
        let code = [0xa3, 0x20, 0, 0, 0, 0xe8, 6, 0, 0, 0];
        assert!(translate(&code, 0x1000, |_| false).is_err());
        let (body, exit) = translate(&code, 0x1000, |addr| addr == 0x20).unwrap();
        assert_eq!(exit, Exit::Direct(0x1010));
        assert!(body.ends_with("cpu.push(0x100a);\n"));
    }
}
