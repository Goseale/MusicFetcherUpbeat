use std::env;
use std::fs;
use std::path::PathBuf;

const ICON_PATH: &str = "assets/app.ico";
const RT_ICON: u16 = 3;
const RT_GROUP_ICON: u16 = 14;
const LANG_EN_US: u16 = 0x0409;

// Embeds assets/app.ico as the executable icon. MSVC's link.exe accepts a
// compiled .res file directly, so no rc.exe or Windows SDK is required.
fn main() {
    println!("cargo:rerun-if-changed={ICON_PATH}");
    if env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("msvc") {
        return;
    }

    let ico = fs::read(ICON_PATH).expect("failed to read icon");
    let res = ico_to_res(&ico);
    let out = PathBuf::from(env::var("OUT_DIR").unwrap()).join("app_icon.res");
    fs::write(&out, res).expect("failed to write icon resource");
    println!("cargo:rustc-link-arg-bins={}", out.display());
}

fn ico_to_res(ico: &[u8]) -> Vec<u8> {
    let u16_at = |offset: usize| u16::from_le_bytes([ico[offset], ico[offset + 1]]);
    let u32_at = |offset: usize| u32::from_le_bytes(ico[offset..offset + 4].try_into().unwrap());
    assert_eq!(u16_at(2), 1, "{ICON_PATH} is not an icon file");
    let count = u16_at(4);

    let mut res = Vec::new();
    write_resource(&mut res, 0, 0, 0, &[]);

    let mut group = Vec::new();
    group.extend_from_slice(&0u16.to_le_bytes());
    group.extend_from_slice(&1u16.to_le_bytes());
    group.extend_from_slice(&count.to_le_bytes());

    for index in 0..count {
        let entry = 6 + index as usize * 16;
        let size = u32_at(entry + 8) as usize;
        let offset = u32_at(entry + 12) as usize;
        let id = index + 1;
        write_resource(&mut res, RT_ICON, id, 0x1010, &ico[offset..offset + size]);

        group.extend_from_slice(&ico[entry..entry + 12]);
        group.extend_from_slice(&id.to_le_bytes());
    }

    write_resource(&mut res, RT_GROUP_ICON, 1, 0x1030, &group);
    res
}

fn write_resource(res: &mut Vec<u8>, kind: u16, name: u16, flags: u16, data: &[u8]) {
    let ordinal = |value: u16| [0xFFFF, value];
    res.extend_from_slice(&(data.len() as u32).to_le_bytes());
    res.extend_from_slice(&32u32.to_le_bytes());
    for word in ordinal(kind).into_iter().chain(ordinal(name)) {
        res.extend_from_slice(&word.to_le_bytes());
    }
    res.extend_from_slice(&0u32.to_le_bytes());
    res.extend_from_slice(&flags.to_le_bytes());
    let language = if kind == 0 { 0 } else { LANG_EN_US };
    res.extend_from_slice(&language.to_le_bytes());
    res.extend_from_slice(&0u32.to_le_bytes());
    res.extend_from_slice(&0u32.to_le_bytes());
    res.extend_from_slice(data);
    while res.len() % 4 != 0 {
        res.push(0);
    }
}
