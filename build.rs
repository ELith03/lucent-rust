use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn resource_compiler() -> Option<PathBuf> {
    if let Some(compiler) = env::var_os("RC") {
        let p = PathBuf::from(compiler);
        if p.is_file() {
            return Some(p);
        }
    }
    // A regular PowerShell session may have the SDK installed without rc.exe on PATH.
    let sdk = env::var_os("WindowsSdkDir").map(PathBuf::from).or_else(|| {
        env::var_os("ProgramFiles(x86)")
            .map(|p| PathBuf::from(p).join("Windows Kits/10"))
    });
    if let Some(sdk_dir) = sdk {
        let mut versions: Vec<_> = sdk_dir
            .join("bin")
            .read_dir()
            .into_iter()
            .flatten()
            .filter_map(Result::ok)
            .map(|entry| entry.path().join("x64/rc.exe"))
            .filter(|path| path.is_file())
            .collect();
        versions.sort();
        if let Some(p) = versions.pop() {
            return Some(p);
        }
    }
    None
}

fn push_res_entry(out: &mut Vec<u8>, res_type: u16, res_id: u16, data: &[u8]) {
    let header_size: u32 = 32;
    let data_size: u32 = data.len() as u32;
    out.extend_from_slice(&data_size.to_le_bytes());
    out.extend_from_slice(&header_size.to_le_bytes());
    // Type (integer ordinal): 0xFFFF, type_id
    out.extend_from_slice(&0xFFFFu16.to_le_bytes());
    out.extend_from_slice(&res_type.to_le_bytes());
    // Name (integer ordinal): 0xFFFF, res_id
    out.extend_from_slice(&0xFFFFu16.to_le_bytes());
    out.extend_from_slice(&res_id.to_le_bytes());
    // DataVersion (4), MemoryFlags (2 = MOVEABLE|DISCARDABLE 0x1030), LanguageId (2 = 0x0409), Version (4), Characteristics (4)
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0x1030u16.to_le_bytes());
    out.extend_from_slice(&0x0409u16.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(data);
    while out.len() % 4 != 0 {
        out.push(0);
    }
}

/// Pure-Rust Win32 `.res` writer for `1 ICON "assets/lucent.ico"` when Windows SDK `rc.exe` is absent.
fn write_icon_res_fallback(ico_path: &Path, res_path: &Path) {
    let ico = fs::read(ico_path).expect("Could not read assets/lucent.ico");
    assert!(ico.len() >= 6, "Invalid ICO header");
    let count = u16::from_le_bytes([ico[4], ico[5]]) as usize;
    assert!(count > 0 && ico.len() >= 6 + count * 16, "Invalid ICO directory");

    let mut out = Vec::with_capacity(ico.len() + 1024);
    // 32-byte empty Win32 .res signature header
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&32u32.to_le_bytes());
    out.extend_from_slice(&0xFFFFu16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0xFFFFu16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&[0u8; 16]);

    // Build RT_GROUP_ICON payload + emit each RT_ICON (3)
    let mut grp = Vec::with_capacity(6 + count * 14);
    grp.extend_from_slice(&ico[0..6]);
    for i in 0..count {
        let base = 6 + i * 16;
        let bytes_in_res = u32::from_le_bytes([ico[base + 8], ico[base + 9], ico[base + 10], ico[base + 11]]) as usize;
        let img_offset = u32::from_le_bytes([ico[base + 12], ico[base + 13], ico[base + 14], ico[base + 15]]) as usize;
        let img_end = img_offset.checked_add(bytes_in_res).expect("ICO slice overflow");
        let icon_id = (i + 1) as u16;
        push_res_entry(&mut out, 3 /* RT_ICON */, icon_id, &ico[img_offset..img_end]);
        grp.extend_from_slice(&ico[base..base + 12]);
        grp.extend_from_slice(&icon_id.to_le_bytes());
    }
    push_res_entry(&mut out, 14 /* RT_GROUP_ICON */, 1, &grp);
    fs::write(res_path, &out).expect("Could not write fallback lucent.res");
}

fn push_res_dir_header(out: &mut Vec<u8>, id_entries: u16) {
    // IMAGE_RESOURCE_DIRECTORY (16 bytes): Characteristics, TimeDateStamp, Major, Minor, Named, Id
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&id_entries.to_le_bytes());
}

fn push_res_dir_entry(out: &mut Vec<u8>, id: u32, offset: u32, is_dir: bool) {
    out.extend_from_slice(&id.to_le_bytes());
    let val = if is_dir { offset | 0x8000_0000 } else { offset };
    out.extend_from_slice(&val.to_le_bytes());
}

/// Pure-Rust x86-64 COFF `.o` resource writer for GNU toolchains (`x86_64-pc-windows-gnu`)
/// where `ld` expects a COFF `.rsrc` object instead of a raw `.res` file.
fn write_icon_coff_x64(ico_path: &Path, obj_path: &Path) {
    let ico = fs::read(ico_path).expect("Could not read assets/lucent.ico");
    assert!(ico.len() >= 6, "Invalid ICO header");
    let count = u16::from_le_bytes([ico[4], ico[5]]) as usize;
    assert!(count > 0 && ico.len() >= 6 + count * 16, "Invalid ICO directory");

    let mut payloads: Vec<Vec<u8>> = Vec::with_capacity(count + 1);
    let mut grp = Vec::with_capacity(6 + count * 14);
    grp.extend_from_slice(&ico[0..6]);
    for i in 0..count {
        let base = 6 + i * 16;
        let bytes_in_res =
            u32::from_le_bytes([ico[base + 8], ico[base + 9], ico[base + 10], ico[base + 11]])
                as usize;
        let img_offset =
            u32::from_le_bytes([ico[base + 12], ico[base + 13], ico[base + 14], ico[base + 15]])
                as usize;
        let img_end = img_offset
            .checked_add(bytes_in_res)
            .expect("ICO slice overflow");
        let icon_id = (i + 1) as u16;
        payloads.push(ico[img_offset..img_end].to_vec());
        grp.extend_from_slice(&ico[base..base + 12]);
        grp.extend_from_slice(&icon_id.to_le_bytes());
    }
    payloads.push(grp);

    let total_items = count + 1;
    // Compute exact offsets inside `.rsrc`
    let off_l1: u32 = 0; // 16 + 2*8 = 32
    let off_l2_icon: u32 = off_l1 + 16 + 2 * 8;
    let off_l2_grp: u32 = off_l2_icon + 16 + (count as u32) * 8;
    let off_l3_base: u32 = off_l2_grp + 16 + 8;
    let off_data_entries: u32 = off_l3_base + (total_items as u32) * (16 + 8);
    let mut next_payload_off: u32 = off_data_entries + (total_items as u32) * 16;

    let mut payload_offs = Vec::with_capacity(total_items);
    for p in &payloads {
        payload_offs.push(next_payload_off);
        let padded = (p.len() as u32 + 3) & !3;
        next_payload_off += padded;
    }

    let mut rsrc = Vec::with_capacity(next_payload_off as usize);
    // Level 1: Root (type 3 = RT_ICON, type 14 = RT_GROUP_ICON, ascending)
    push_res_dir_header(&mut rsrc, 2);
    push_res_dir_entry(&mut rsrc, 3, off_l2_icon, true);
    push_res_dir_entry(&mut rsrc, 14, off_l2_grp, true);

    // Level 2a: RT_ICON IDs 1..=count
    push_res_dir_header(&mut rsrc, count as u16);
    for i in 0..count {
        push_res_dir_entry(&mut rsrc, (i + 1) as u32, off_l3_base + (i as u32) * 24, true);
    }

    // Level 2b: RT_GROUP_ICON ID 1
    push_res_dir_header(&mut rsrc, 1);
    push_res_dir_entry(&mut rsrc, 1, off_l3_base + (count as u32) * 24, true);

    // Level 3: Language (0x0409) -> DataEntry
    for i in 0..total_items {
        push_res_dir_header(&mut rsrc, 1);
        push_res_dir_entry(&mut rsrc, 0x0409, off_data_entries + (i as u32) * 16, false);
    }

    // IMAGE_RESOURCE_DATA_ENTRY array + collect COFF relocations
    let mut relocs = Vec::with_capacity(total_items);
    for (i, p) in payloads.iter().enumerate() {
        let entry_off = rsrc.len() as u32;
        relocs.push(entry_off);
        rsrc.extend_from_slice(&payload_offs[i].to_le_bytes()); // OffsetToData (relocated via ADDR32NB)
        rsrc.extend_from_slice(&(p.len() as u32).to_le_bytes()); // Size
        rsrc.extend_from_slice(&0u32.to_le_bytes()); // CodePage
        rsrc.extend_from_slice(&0u32.to_le_bytes()); // Reserved
    }

    // Payloads (4-byte aligned)
    for p in &payloads {
        rsrc.extend_from_slice(p);
        while rsrc.len() % 4 != 0 {
            rsrc.push(0);
        }
    }

    // Assemble x86-64 COFF object file
    let raw_data_ptr: u32 = 20 + 40;
    let reloc_ptr: u32 = raw_data_ptr + rsrc.len() as u32;
    let sym_ptr: u32 = reloc_ptr + (relocs.len() as u32) * 10;

    let mut obj = Vec::with_capacity(sym_ptr as usize + 22);
    // COFF File Header (20 bytes)
    obj.extend_from_slice(&0x8664u16.to_le_bytes()); // Machine: AMD64
    obj.extend_from_slice(&1u16.to_le_bytes()); // NumberOfSections
    obj.extend_from_slice(&0u32.to_le_bytes()); // TimeDateStamp
    obj.extend_from_slice(&sym_ptr.to_le_bytes()); // PointerToSymbolTable
    obj.extend_from_slice(&1u32.to_le_bytes()); // NumberOfSymbols
    obj.extend_from_slice(&0u16.to_le_bytes()); // SizeOfOptionalHeader
    obj.extend_from_slice(&0u16.to_le_bytes()); // Characteristics

    // Section Header `.rsrc` (40 bytes)
    obj.extend_from_slice(b".rsrc\0\0\0");
    obj.extend_from_slice(&0u32.to_le_bytes()); // VirtualSize
    obj.extend_from_slice(&0u32.to_le_bytes()); // VirtualAddress
    obj.extend_from_slice(&(rsrc.len() as u32).to_le_bytes()); // SizeOfRawData
    obj.extend_from_slice(&raw_data_ptr.to_le_bytes()); // PointerToRawData
    obj.extend_from_slice(&reloc_ptr.to_le_bytes()); // PointerToRelocations
    obj.extend_from_slice(&0u32.to_le_bytes()); // PointerToLinenumbers
    obj.extend_from_slice(&(relocs.len() as u16).to_le_bytes()); // NumberOfRelocations
    obj.extend_from_slice(&0u16.to_le_bytes()); // NumberOfLinenumbers
    obj.extend_from_slice(&0x4000_0040u32.to_le_bytes()); // INITIALIZED_DATA | MEM_READ

    // Section raw data
    obj.extend_from_slice(&rsrc);

    // COFF Relocations (10 bytes each): IMAGE_REL_AMD64_ADDR32NB = 3
    for va in relocs {
        obj.extend_from_slice(&va.to_le_bytes());
        obj.extend_from_slice(&0u32.to_le_bytes()); // SymbolTableIndex 0 = `.rsrc`
        obj.extend_from_slice(&3u16.to_le_bytes()); // Type = IMAGE_REL_AMD64_ADDR32NB
    }

    // Symbol Table (18 bytes): static section symbol `.rsrc`
    obj.extend_from_slice(b".rsrc\0\0\0");
    obj.extend_from_slice(&0u32.to_le_bytes()); // Value
    obj.extend_from_slice(&1i16.to_le_bytes()); // SectionNumber = 1
    obj.extend_from_slice(&0u16.to_le_bytes()); // Type
    obj.push(3); // StorageClass = IMAGE_SYM_CLASS_STATIC
    obj.push(0); // NumberOfAuxSymbols

    // Empty String Table (4 bytes = length 4)
    obj.extend_from_slice(&4u32.to_le_bytes());

    fs::write(obj_path, &obj).expect("Could not write fallback lucent_res.o");
}

fn main() {
    println!("cargo:rerun-if-changed=assets/lucent.ico");
    println!("cargo:rerun-if-changed=assets/lucent.rc");
    println!("cargo:rerun-if-env-changed=RC");
    println!("cargo:rerun-if-env-changed=WindowsSdkDir");
    let out_dir = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if target_env == "gnu" {
        let obj = out_dir.join("lucent_res.o");
        write_icon_coff_x64(Path::new("assets/lucent.ico"), &obj);
        println!("cargo:rustc-link-arg-bin=lucent-rust={}", obj.display());
        return;
    }
    let resource = out_dir.join("lucent.res");
    let compiled_with_rc = resource_compiler()
        .and_then(|rc| {
            Command::new(rc)
                .args(["/nologo", "/fo"])
                .arg(&resource)
                .arg("assets/lucent.rc")
                .status()
                .ok()
        })
        .is_some_and(|s| s.success());
    if !compiled_with_rc {
        write_icon_res_fallback(Path::new("assets/lucent.ico"), &resource);
    }
    println!(
        "cargo:rustc-link-arg-bin=lucent-rust={}",
        resource.display()
    );
}
