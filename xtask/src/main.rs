//! Local analysis tasks. Run with `cargo xtask <command>`.
//!
//! The game image is taken from `--iso <path>` or, by default, from the
//! git-ignored `test_games.json` at the workspace root.

use std::error::Error;
use std::fs::File;
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};

use pmre_image::IsoImage;
use pmre_ishield::ZArchive;
use pmre_pe::{ImportName, PeImage};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

mod recompile;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

const USAGE: &str = "\
usage: cargo xtask <command> [options]

commands:
  install-bin <DIR> [--release] [CARGO ARGS...]
                           build phantom_menace_re.exe and copy it into DIR
                           (also `cargo install-bin <DIR>`)
  ls                       list every file in the image
  x64-entry --out FILE.rs  translate WMAIN startup until an unhandled import
  manifest [--out FILE]    write a JSON manifest (path, size, SHA-256) of the image
  pe <PATH-IN-IMAGE>       dump PE headers, sections, imports and exports
  disasm <PATH-IN-IMAGE> <RVA|EXPORT> [COUNT]
                           disassemble COUNT (default 60) instructions
  extract <PATH-IN-IMAGE> --out FILE
                           copy one file out of the image
  z <PATH-IN-IMAGE> [--out DIR]
                           expand an InstallShield 3 .Z archive in memory and
                           print sizes and SHA-256 (writes files only with --out)

options:
  --iso PATH               image to read (default: first entry of test_games.json)
  --game ID                pick an entry of test_games.json by id";

#[derive(Deserialize)]
struct TestGames {
    release_dir: Option<PathBuf>,
    #[serde(default)]
    games: Vec<TestGame>,
}

#[derive(Deserialize)]
struct TestGame {
    id: String,
    iso: PathBuf,
}

#[derive(Serialize)]
struct Manifest {
    volume_id: String,
    joliet: bool,
    image_size: u64,
    image_sha256: String,
    files: Vec<ManifestFile>,
}

#[derive(Serialize)]
struct ManifestFile {
    path: String,
    size: u32,
    sha256: String,
}

struct Args {
    command: String,
    positional: Vec<String>,
    iso: Option<PathBuf>,
    game: Option<String>,
    out: Option<PathBuf>,
}

fn parse_args() -> Result<Args> {
    let mut raw = std::env::args().skip(1);
    let command = raw.next().ok_or(USAGE)?;
    let mut args = Args {
        command,
        positional: Vec::new(),
        iso: None,
        game: None,
        out: None,
    };
    while let Some(arg) = raw.next() {
        let mut value = || raw.next().ok_or_else(|| format!("{arg} needs a value"));
        match arg.as_str() {
            "--iso" => args.iso = Some(value()?.into()),
            "--game" => args.game = Some(value()?),
            "--out" => args.out = Some(value()?.into()),
            "-h" | "--help" => return Err(USAGE.into()),
            s if s.starts_with("--") => return Err(format!("unknown option {s}\n\n{USAGE}").into()),
            _ => args.positional.push(arg),
        }
    }
    Ok(args)
}

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf)
}

fn local_config() -> Result<Option<TestGames>> {
    let config = workspace_root().join("test_games.json");
    let text = match std::fs::read_to_string(&config) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("cannot read {}: {e}", config.display()).into()),
    };
    Ok(Some(
        serde_json::from_str(&text).map_err(|e| format!("{}: {e}", config.display()))?,
    ))
}

fn resolve_iso(args: &Args) -> Result<PathBuf> {
    if let Some(iso) = &args.iso {
        return Ok(iso.clone());
    }
    let games =
        local_config()?.ok_or("copy test_games.example.json to test_games.json or pass --iso")?;
    let game = match &args.game {
        Some(id) => games.games.into_iter().find(|g| &g.id == id),
        None => games.games.into_iter().next(),
    };
    Ok(game.ok_or("no matching game in test_games.json")?.iso)
}

fn open_image(path: &Path) -> Result<IsoImage<BufReader<File>>> {
    let file = File::open(path).map_err(|e| format!("cannot open {}: {e}", path.display()))?;
    Ok(IsoImage::open(BufReader::with_capacity(1 << 20, file))?)
}

fn sha256_hex(reader: &mut impl Read) -> io::Result<(u64, String)> {
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    let mut total = 0u64;
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        total = total.saturating_add(n as u64);
    }
    let hex = hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    Ok((total, hex))
}

fn cmd_ls(iso_path: &Path) -> Result<()> {
    let mut iso = open_image(iso_path)?;
    let mut out = BufWriter::new(io::stdout().lock());
    for entry in iso.walk()? {
        if entry.is_dir {
            writeln!(out, "{:>12}  {}/", "", entry.path)?;
        } else {
            writeln!(out, "{:>12}  {}", entry.size, entry.path)?;
        }
    }
    Ok(())
}

fn cmd_manifest(iso_path: &Path, out_path: Option<&Path>) -> Result<()> {
    let (image_size, image_sha256) = sha256_hex(&mut BufReader::new(File::open(iso_path)?))?;
    let mut iso = open_image(iso_path)?;
    let mut files = Vec::new();
    for entry in iso.walk()?.into_iter().filter(|e| !e.is_dir) {
        let (size, sha256) = sha256_hex(&mut iso.open_file(&entry)?)?;
        if size != u64::from(entry.size) {
            return Err(
                format!("{}: read {size} bytes, expected {}", entry.path, entry.size).into(),
            );
        }
        files.push(ManifestFile {
            path: entry.path,
            size: entry.size,
            sha256,
        });
    }
    let manifest = Manifest {
        volume_id: iso.volume_id().to_owned(),
        joliet: iso.is_joliet(),
        image_size,
        image_sha256,
        files,
    };
    let json = serde_json::to_string_pretty(&manifest)?;
    match out_path {
        Some(path) => {
            std::fs::write(path, json)?;
            eprintln!("wrote {} ({} files)", path.display(), manifest.files.len());
        }
        None => println!("{json}"),
    }
    Ok(())
}

fn cmd_pe(iso_path: &Path, inner: &str) -> Result<()> {
    let mut iso = open_image(iso_path)?;
    let entry = iso.find(inner)?;
    let data = iso.read_file(&entry)?;
    let pe = PeImage::parse(&data)?;
    let mut out = BufWriter::new(io::stdout().lock());

    writeln!(out, "{}  ({} bytes)", entry.path, data.len())?;
    writeln!(out, "  timestamp      {:#010x}", pe.timestamp)?;
    writeln!(out, "  image base     {:#010x}", pe.image_base)?;
    writeln!(
        out,
        "  entry          {:#010x} (rva {:#x})",
        pe.image_base.wrapping_add(pe.entry_rva),
        pe.entry_rva
    )?;
    writeln!(out, "  size of image  {:#x}", pe.size_of_image)?;
    writeln!(out, "  relocations    {}", pe.relocations.len())?;
    writeln!(out, "sections:")?;
    for s in &pe.sections {
        writeln!(
            out,
            "  {:<8} va {:#08x} vsize {:#08x} raw {:#08x}+{:#08x} flags {:#010x}{}",
            s.name,
            s.virtual_address,
            s.virtual_size,
            s.raw_offset,
            s.raw_size,
            s.characteristics,
            if s.is_executable() { " X" } else { "" }
        )?;
    }
    let code_relocs = pe
        .relocations
        .iter()
        .filter(|&&rva| pe.section_for_rva(rva).is_some_and(|s| s.is_executable()))
        .count();
    writeln!(
        out,
        "  relocations inside executable sections: {code_relocs}"
    )?;
    writeln!(out, "imports:")?;
    for dll in &pe.imports {
        writeln!(out, "  {} ({})", dll.dll, dll.imports.len())?;
        for import in &dll.imports {
            let hint = match &import.name {
                ImportName::Name { hint, .. } => format!(" hint {hint}"),
                ImportName::Ordinal(_) => String::new(),
            };
            writeln!(
                out,
                "    iat {:#08x}  {}{hint}",
                import.iat_rva, import.name
            )?;
        }
    }
    writeln!(out, "exports: {}", pe.exports.len())?;
    for e in &pe.exports {
        let name = e.name.as_deref().unwrap_or("-");
        match &e.forwarder {
            Some(f) => writeln!(out, "  #{:<4} {name} -> {f}", e.ordinal)?,
            None => writeln!(out, "  #{:<4} {name} @ {:#08x}", e.ordinal, e.rva)?,
        }
    }
    Ok(())
}

/// Copies one file out of the image, for analysis with other tools.
fn cmd_extract(iso_path: &Path, inner: &str, out: &Path) -> Result<()> {
    let mut iso = open_image(iso_path)?;
    let entry = iso.find(inner)?;
    let data = iso.read_file(&entry)?;
    std::fs::write(out, &data)?;
    println!("{} -> {} ({} bytes)", entry.path, out.display(), data.len());
    Ok(())
}

fn cmd_z(iso_path: &Path, inner: &str, out_dir: Option<&Path>) -> Result<()> {
    let mut iso = open_image(iso_path)?;
    let entry = iso.find(inner)?;
    let data = iso.read_file(&entry)?;
    let archive = ZArchive::parse(&data)?;
    for file in &archive.files {
        let started = std::time::Instant::now();
        let mut expanded = Vec::with_capacity(usize::try_from(file.size)?);
        archive.extract(file, &mut expanded)?;
        let elapsed = started.elapsed();
        let (_, sha256) = sha256_hex(&mut expanded.as_slice())?;
        println!(
            "{}  {} -> {} bytes  {:.2}s  sha256 {sha256}",
            file.path,
            file.compressed_size,
            expanded.len(),
            elapsed.as_secs_f64()
        );
        if let Some(dir) = out_dir {
            let name = file.path.rsplit('\\').next().unwrap_or(&file.path);
            let path = dir.join(name);
            std::fs::write(&path, &expanded)?;
            println!("  wrote {}", path.display());
        }
    }
    Ok(())
}

fn cmd_disasm(iso_path: &Path, inner: &str, start: &str, count: usize) -> Result<()> {
    use iced_x86::{Decoder, DecoderOptions, Formatter, Instruction, IntelFormatter};

    let mut iso = open_image(iso_path)?;
    let entry = iso.find(inner)?;
    let data = iso.read_file(&entry)?;
    let pe = PeImage::parse(&data)?;
    let rva = match start.strip_prefix("0x") {
        Some(hex) => u32::from_str_radix(hex, 16)?,
        None => {
            pe.export_by_name(start)
                .ok_or_else(|| format!("no export {start}"))?
                .rva
        }
    };
    let image = pe.map()?;
    let start_offset = usize::try_from(rva)?;
    let code = image.get(start_offset..).ok_or("RVA outside image")?;
    let ip = u64::from(pe.image_base.wrapping_add(rva));
    let mut decoder = Decoder::with_ip(32, code, ip, DecoderOptions::NONE);
    let mut formatter = IntelFormatter::new();
    let mut text = String::new();
    let mut instruction = Instruction::default();
    let mut out = BufWriter::new(io::stdout().lock());
    for _ in 0..count {
        if !decoder.can_decode() {
            break;
        }
        decoder.decode_out(&mut instruction);
        text.clear();
        formatter.format(&instruction, &mut text);
        let at = usize::try_from(instruction.ip().saturating_sub(ip))?;
        let bytes: String = code[at..at.saturating_add(instruction.len())]
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        writeln!(out, "{:08x}  {bytes:<20} {text}", instruction.ip())?;
    }
    Ok(())
}

fn run() -> Result<()> {
    let args = parse_args()?;
    match args.command.as_str() {
        "ls" => cmd_ls(&resolve_iso(&args)?),
        "x64-entry" => {
            let out = args.out.as_ref().ok_or("x64-entry needs --out FILE.rs")?;
            let mut iso = open_image(&resolve_iso(&args)?)?;
            let entry = iso.find("GAMEDATA/BIN/WMAIN.EXE")?;
            let data = iso.read_file(&entry)?;
            let source = recompile::entry(&PeImage::parse(&data)?)?;
            std::fs::write(out, source)?;
            Ok(())
        }
        "manifest" => cmd_manifest(&resolve_iso(&args)?, args.out.as_deref()),
        "pe" => {
            let inner = args
                .positional
                .first()
                .ok_or("pe needs a path inside the image")?;
            cmd_pe(&resolve_iso(&args)?, inner)
        }
        "disasm" => {
            let inner = args
                .positional
                .first()
                .ok_or("disasm needs a path inside the image")?;
            let start = args
                .positional
                .get(1)
                .ok_or("disasm needs an RVA or export name")?;
            let count = args.positional.get(2).map_or(Ok(60), |c| c.parse())?;
            cmd_disasm(&resolve_iso(&args)?, inner, start, count)
        }
        "extract" => {
            let inner = args
                .positional
                .first()
                .ok_or("extract needs a path inside the image")?;
            let out = args.out.as_deref().ok_or("extract needs --out FILE")?;
            cmd_extract(&resolve_iso(&args)?, inner, out)
        }
        "z" => {
            let inner = args
                .positional
                .first()
                .ok_or("z needs a path inside the image")?;
            cmd_z(&resolve_iso(&args)?, inner, args.out.as_deref())
        }
        "-h" | "--help" | "help" => {
            println!("{USAGE}");
            Ok(())
        }
        other => Err(format!("unknown command {other}\n\n{USAGE}").into()),
    }
}

fn main() {
    let mut raw = std::env::args().skip(1);
    if raw.next().as_deref() == Some("install-bin") {
        let rest: Vec<String> = raw.collect();
        if let Err(e) = install_bin(&rest) {
            eprintln!("error: {e}");
            std::process::exit(1);
        }
        return;
    }
    if let Err(e) = run() {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}

/// The game executable's binary name.
const GAME_BIN: &str = "phantom_menace_re";

fn install_locale(dir: &Path) -> Result<()> {
    let locales = dir.join("locales");
    std::fs::create_dir_all(&locales)?;
    std::fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../crates/pmre_loader32/locales/ja.json"),
        locales.join("ja.json"),
    )?;
    Ok(())
}

/// `cargo install-bin <dir> [--release] [cargo args...]`: builds the game
/// executable and copies it into the requested directory.
fn install_bin(args: &[String]) -> Result<()> {
    let (dir, cargo_args) = match args.split_first() {
        Some((dir, rest)) if !dir.starts_with('-') => (PathBuf::from(dir), rest),
        _ => {
            return Err("usage: cargo install-bin <dir> [--release] [cargo args...]".into());
        }
    };
    let (local_copy, cargo_args) = match cargo_args {
        [flag, rest @ ..] if flag == "--local-copy" => (true, rest),
        _ => (false, cargo_args),
    };
    std::fs::create_dir_all(&dir)?;
    let exe = build_game(cargo_args)?;
    std::fs::copy(&exe, dir.join("phantom_menace_re.exe"))?;
    install_locale(&dir)?;
    if local_copy && let Some(destination) = local_config()?.and_then(|config| config.release_dir) {
        if !destination.is_absolute() {
            return Err("expected an absolute directory for release_dir in test_games.json".into());
        }
        std::fs::create_dir_all(&destination)?;
        let path = destination.join("phantom_menace_re.exe");
        std::fs::copy(&exe, &path).map_err(|e| format!("copy to {}: {e}", path.display()))?;
        install_locale(&destination)?;
        eprintln!("Installed {}", path.display());
    }
    Ok(())
}

fn build_game(cargo_args: &[String]) -> Result<PathBuf> {
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_owned());
    // Diagnostics go to the terminal; stdout carries the JSON that says
    // where the executable landed (target and CARGO_TARGET_DIR included).
    let mut child = std::process::Command::new(cargo)
        .args(["build", "-p", "pmre_loader32", "--bin", GAME_BIN])
        .arg("--message-format=json-render-diagnostics")
        .args(cargo_args)
        .stdout(std::process::Stdio::piped())
        .spawn()?;
    let mut exe = None;
    if let Some(stdout) = child.stdout.take() {
        for line in io::BufRead::lines(BufReader::new(stdout)).map_while(io::Result::ok) {
            exe = executable_in(&line).or(exe);
        }
    }
    if !child.wait()?.success() {
        return Err("cargo build failed".into());
    }
    exe.ok_or_else(|| "cargo built no phantom_menace_re executable".into())
}

/// The game executable, if `line` (one of cargo's JSON messages) announces
/// it.
fn executable_in(line: &str) -> Option<PathBuf> {
    let message: serde_json::Value = serde_json::from_str(line).ok()?;
    if message["reason"] != "compiler-artifact" || message["target"]["name"] != GAME_BIN {
        return None;
    }
    message["executable"].as_str().map(PathBuf::from)
}
