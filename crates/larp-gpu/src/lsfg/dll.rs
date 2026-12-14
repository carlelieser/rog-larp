//! The shaders of LSFG out of the user's own `Lossless.dll`: which they are, where the file is looked for, and the
//! reading of them. The file is read as data, never loaded or run.
//!
//! The shaders are D3D11 compute programs (DXBC), each a resource of type `RT_RCDATA` under a number of its own.
//! A file that holds other programs under the numbers (another version of Lossless Scaling) is refused: each
//! program's declared textures, storage textures, constants and group size are compared with what [`super::graph`]
//! binds to it.

use std::path::{Path, PathBuf};

/// The file's name.
const FILE: &str = "Lossless.dll";

/// The largest file read.
const MOST_BYTES: u64 = 64 << 20;

/// `RT_RCDATA`.
const RCDATA: u32 = 10;

/// The programs of one model, in the order the arrays here go by.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Shader {
    /// The picture's luma at the flow's size, and six halvings of it.
    Luma,
    /// One level's features, in four steps (the first two at half its size, the others at a quarter).
    Features(u8),
    /// What moved over the last three frames, in five steps.
    Change(u8),
    /// The motion between two frames at one level, in five steps, from the coarser level's.
    Motion(u8),
    /// The finer levels' second motion, in five steps.
    Second(u8),
    /// The finer levels' blending, in five steps.
    Blend(u8),
    /// The picture generated.
    Picture,
}

/// The programs of one model.
pub(super) const SHADERS: usize = 26;

impl Shader {
    pub(super) const ALL: [Shader; SHADERS] = {
        use Shader::*;
        [
            Luma, Features(0), Features(1), Features(2), Features(3), Change(0), Change(1), Change(2), Change(3),
            Change(4), Motion(0), Motion(1), Motion(2), Motion(3), Motion(4), Second(0), Second(1), Second(2),
            Second(3), Second(4), Blend(0), Blend(1), Blend(2), Blend(3), Blend(4), Picture,
        ]
    };

    pub(super) fn index(self) -> usize {
        match self {
            Shader::Luma => 0,
            Shader::Features(step) => 1 + usize::from(step),
            Shader::Change(step) => 5 + usize::from(step),
            Shader::Motion(step) => 10 + usize::from(step),
            Shader::Second(step) => 15 + usize::from(step),
            Shader::Blend(step) => 20 + usize::from(step),
            Shader::Picture => 25,
        }
    }

    /// The program's number in the file, for the quality model or the performance one. (The first step of the
    /// motion and of the second motion is one program.)
    fn resource(self, quality: bool) -> u32 {
        let step = |first: u32, step: u8| first + u32::from(step);
        match (self, quality) {
            (Shader::Luma, _) => 255,
            (Shader::Picture, _) => 256,
            (Shader::Motion(0) | Shader::Second(0), true) => 257,
            (Shader::Blend(0), true) => 258,
            (Shader::Motion(n), true) => step(258, n),
            (Shader::Second(n), true) => step(262, n),
            (Shader::Features(n), true) => step(267, n),
            (Shader::Blend(n), true) => step(270, n),
            (Shader::Change(n), true) => step(275, n),
            (Shader::Motion(0) | Shader::Second(0), false) => 280,
            (Shader::Blend(0), false) => 281,
            (Shader::Motion(n), false) => step(281, n),
            (Shader::Second(n), false) => step(285, n),
            (Shader::Features(n), false) => step(290, n),
            (Shader::Blend(n), false) => step(293, n),
            (Shader::Change(n), false) => step(298, n),
        }
    }

    /// What the graph gives the program: textures, storage textures, whether it reads the constants, and the side
    /// of its square thread group.
    pub(super) fn interface(self, quality: bool) -> Interface {
        let parts = if quality { 4 } else { 2 };
        let half = parts / 2;
        let (textures, storage, constants, group) = match self {
            Shader::Luma => (1, 7, true, 32),
            Shader::Features(0) => (1, half, false, 8),
            Shader::Features(1) => (half, half, false, 8),
            Shader::Features(2) => (half, parts, false, 8),
            Shader::Features(_) => (parts, parts, false, 8),
            Shader::Change(0) => (3 * parts, 2, false, 8),
            Shader::Change(4) => (2, 6, true, 32),
            Shader::Change(_) => (2, 2, false, 8),
            Shader::Motion(0) | Shader::Second(0) => (2 * parts + 1, 3, true, 8),
            Shader::Motion(1) | Shader::Second(1) => (3, parts, false, 8),
            Shader::Motion(4) | Shader::Second(4) => (parts + 2, 1, true, 8),
            Shader::Motion(_) | Shader::Second(_) => (parts, parts, false, 8),
            Shader::Blend(0) => (2 * parts + 2, half, true, 8),
            Shader::Blend(4) => (half + 1, 1, true, 8),
            Shader::Blend(_) => (half, half, false, 8),
            Shader::Picture => (5, 1, true, 16),
        };
        Interface { textures, storage, constants, group: [group, group, 1] }
    }
}

/// What a program declares.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Interface {
    pub textures: usize,
    pub storage: usize,
    pub constants: bool,
    pub group: [u32; 3],
}

/// Where the file is looked for, in this order: what `LARP_LSFG_PATH` names (the folder or the file) and nothing
/// else where it is set; else `lsfg\` beside `larp.exe`, then Steam's own folder.
fn places(named: Option<PathBuf>, exe_folder: Option<&Path>, program_files: Option<PathBuf>) -> Vec<PathBuf> {
    if let Some(named) = named {
        let file = named.extension().is_some_and(|e| e.eq_ignore_ascii_case("dll"));
        return vec![if file { named } else { named.join(FILE) }];
    }
    let steam = program_files.map(|p| p.join(r"Steam\steamapps\common\Lossless Scaling"));
    exe_folder.map(|p| p.join("lsfg")).into_iter().chain(steam).map(|p| p.join(FILE)).collect()
}

/// The file, or why there is none.
pub(super) fn find() -> Result<PathBuf, String> {
    let exe = std::env::current_exe().ok();
    let places = places(
        larp_core::config::env_path("LARP_LSFG_PATH"),
        exe.as_deref().and_then(Path::parent),
        std::env::var_os("ProgramFiles(x86)").map(PathBuf::from),
    );
    places.iter().find(|p| p.is_file()).cloned().ok_or_else(|| {
        let looked: Vec<String> = places.iter().map(|p| p.display().to_string()).collect();
        format!("no {FILE} of Lossless Scaling, which it runs on your own copy of (looked for {})", looked.join(" and "))
    })
}

/// One model's programs, by [`Shader::index`].
pub(super) type Programs = Vec<Vec<u8>>;

/// The programs of both models out of the file at `path`: the performance model's, then the quality model's.
pub(super) fn read(path: &Path) -> Result<[Programs; 2], String> {
    let named = |e: std::io::Error| format!("{} could not be read ({e})", path.display());
    let size = std::fs::metadata(path).map_err(named)?.len();
    if size > MOST_BYTES {
        return Err(format!("{} is {} MB, too large for a {FILE}", path.display(), size >> 20));
    }
    let file = std::fs::read(path).map_err(named)?;
    programs(&file).map_err(|why| format!("{}: {why}", path.display()))
}

fn programs(file: &[u8]) -> Result<[Programs; 2], String> {
    let resources = resources(file).ok_or("not a DLL with shaders in it")?;
    let model = |quality: bool| {
        Shader::ALL
            .into_iter()
            .map(|shader| {
                let id = shader.resource(quality);
                let code = resources
                    .iter()
                    .find(|(found, _)| *found == id)
                    .map(|(_, code)| *code)
                    .ok_or_else(|| format!("no shader {id} in it: not a Lossless Scaling with LSFG 3.1"))?;
                let (wanted, found) = (shader.interface(quality), interface(code));
                if found != Some(wanted) {
                    return Err(format!(
                        "shader {id} is not the one of LSFG 3.1 (wanted {wanted:?}, found {found:?}): a version of \
                         Lossless Scaling this larp does not know"
                    ));
                }
                Ok(code.to_vec())
            })
            .collect::<Result<Programs, String>>()
    };
    Ok([model(false)?, model(true)?])
}

fn u16_at(bytes: &[u8], at: usize) -> Option<u32> {
    let b = bytes.get(at..at.checked_add(2)?)?;
    Some(u32::from(u16::from_le_bytes([b[0], b[1]])))
}

fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
    let b = bytes.get(at..at.checked_add(4)?)?;
    Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

/// The `RT_RCDATA` resources of a 64-bit or 32-bit PE file, by their numbers; `None` for a file that is none.
fn resources(file: &[u8]) -> Option<Vec<(u32, &[u8])>> {
    if file.get(..2)? != b"MZ" {
        return None;
    }
    let pe = u32_at(file, 0x3C)? as usize;
    if file.get(pe..pe.checked_add(4)?)? != b"PE\0\0" {
        return None;
    }
    let optional = pe + 24;
    let directories = optional + if u16_at(file, optional)? == 0x20B { 112 } else { 96 };
    let root_rva = u32_at(file, directories + 2 * 8)?;
    let sections = optional + u16_at(file, pe + 20)? as usize;
    let count = u16_at(file, pe + 6)? as usize;
    let in_file = |rva: u32| {
        (0..count).find_map(|i| {
            let at = sections + i * 40;
            let (start, size, raw) = (u32_at(file, at + 12)?, u32_at(file, at + 16)?, u32_at(file, at + 20)?);
            let into = rva.checked_sub(start)?;
            (into < size).then(|| raw as usize + into as usize)
        })
    };
    let root = in_file(root_rva)?;
    // A directory's entries: each an id and an offset, whose top bit says another directory is there.
    let entries = |at: u32| {
        let at = root + at as usize;
        let many = u16_at(file, at + 12)? as usize + u16_at(file, at + 14)? as usize;
        (0..many).map(|i| Some((u32_at(file, at + 16 + i * 8)?, u32_at(file, at + 20 + i * 8)?))).collect::<Option<Vec<_>>>()
    };
    const DIRECTORY: u32 = 1 << 31;
    let (_, data) = entries(0)?.into_iter().find(|&(kind, at)| kind == RCDATA && at & DIRECTORY != 0)?;
    let mut found = Vec::new();
    for (id, languages) in entries(data & !DIRECTORY)? {
        if id & DIRECTORY != 0 || languages & DIRECTORY == 0 {
            continue;
        }
        let Some(&(_, leaf)) = entries(languages & !DIRECTORY)?.first() else { continue };
        if leaf & DIRECTORY != 0 {
            continue;
        }
        let leaf = root + leaf as usize;
        let start = in_file(u32_at(file, leaf)?)?;
        found.push((id, file.get(start..start.checked_add(u32_at(file, leaf + 4)? as usize)?)?));
    }
    Some(found)
}

/// What a DXBC compute program declares; `None` for anything else. Its textures and its storage textures each
/// start at register 0 without a gap.
fn interface(code: &[u8]) -> Option<Interface> {
    if code.get(..4)? != b"DXBC" {
        return None;
    }
    let chunks = u32_at(code, 28)? as usize;
    let chunk = |name: &[u8; 4]| {
        (0..chunks).find_map(|i| {
            let at = u32_at(code, 32 + i * 4)? as usize;
            let size = u32_at(code, at + 4)? as usize;
            (code.get(at..at + 4)? == name).then(|| code.get(at + 8..(at + 8).checked_add(size)?))?
        })
    };
    let bindings = chunk(b"RDEF")?;
    let (many, first) = (u32_at(bindings, 8)? as usize, u32_at(bindings, 12)? as usize);
    let (mut textures, mut storage, mut constants) = (0, 0, false);
    for i in 0..many {
        let at = first + i * 32;
        let (kind, register) = (u32_at(bindings, at + 4)?, u32_at(bindings, at + 20)? as usize);
        match kind {
            0 if register == 0 => constants = true,
            2 if register == textures => textures += 1,
            3 if register < 2 => {}
            4 if register == storage => storage += 1,
            _ => return None,
        }
    }
    // The tokens: the version, the length, then instructions, each with its length in its first token (a block of
    // custom data in its second).
    let tokens = chunk(b"SHEX")?;
    const COMPUTE: u32 = 5;
    const CUSTOM_DATA: u32 = 0x35;
    const THREAD_GROUP: u32 = 155;
    if u32_at(tokens, 0)? >> 16 != COMPUTE {
        return None;
    }
    let mut at = 8;
    while let Some(token) = u32_at(tokens, at) {
        if token & 0x7FF == THREAD_GROUP {
            let group = [u32_at(tokens, at + 4)?, u32_at(tokens, at + 8)?, u32_at(tokens, at + 12)?];
            return Some(Interface { textures, storage, constants, group });
        }
        let length = if token & 0x7FF == CUSTOM_DATA { u32_at(tokens, at + 4)? } else { token >> 24 & 0x7F };
        if length == 0 {
            return None;
        }
        at = at.checked_add((length as usize).checked_mul(4)?)?;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(words: &[u32]) -> Vec<u8> {
        words.iter().flat_map(|w| w.to_le_bytes()).collect()
    }

    /// A DXBC container with the two chunks read: the bindings as (type, register), and one thread group.
    fn program(bindings: &[(u32, u32)], group: u32) -> Vec<u8> {
        let mut rdef = words(&[0, 0, bindings.len() as u32, 16]);
        for &(kind, register) in bindings {
            rdef.extend(words(&[0, kind, 0, 0, 0, register, 1, 0]));
        }
        // cs_5_0; a custom data block of three tokens whose last looks like a thread group; the thread group.
        let shex = words(&[0x0005_0050, 9, 0x35, 3, 155 | 4 << 24, 155 | 4 << 24, group, group, 1]);
        let mut code = b"DXBC".to_vec();
        let (rdef_at, shex_at) = (40u32, 40 + 8 + rdef.len() as u32);
        code.extend(words(&[0, 0, 0, 0, 1, 0, 2, rdef_at, shex_at]));
        for (name, body) in [(b"RDEF", &rdef), (b"SHEX", &shex)] {
            code.extend(name);
            code.extend(words(&[body.len() as u32]));
            code.extend(body);
        }
        code
    }

    fn program_for(wanted: Interface) -> Vec<u8> {
        let mut bindings = vec![(3, 0)];
        bindings.extend((0..wanted.textures as u32).map(|r| (2, r)));
        bindings.extend((0..wanted.storage as u32).map(|r| (4, r)));
        if wanted.constants {
            bindings.push((0, 0));
        }
        program(&bindings, wanted.group[0])
    }

    /// A 64-bit PE file of one section, at a file offset other than its address, with the resources `data` under
    /// `RT_RCDATA` and a decoy of another type in front of them.
    fn pe(data: &[(u32, Vec<u8>)]) -> Vec<u8> {
        const ADDRESS: u32 = 0x3000;
        const RAW: usize = 0x400;
        let many = data.len() as u32;
        let types = 16 + 2 * 8;
        let ids = types + 16 + many * 8;
        let leaves = ids + many * 24;
        let mut body = words(&[0, 0, 0, 2 << 16, 3, 1 << 31 | types, 10, 1 << 31 | types]);
        body.extend(words(&[0, 0, 0, many << 16]));
        for (i, (id, _)) in data.iter().enumerate() {
            body.extend(words(&[*id, 1 << 31 | (ids + i as u32 * 24)]));
        }
        for i in 0..many {
            body.extend(words(&[0, 0, 0, 1 << 16, 1033, leaves + i * 16]));
        }
        let mut at = leaves + many * 16;
        for (_, bytes) in data {
            body.extend(words(&[ADDRESS + at, bytes.len() as u32, 0, 0]));
            at += bytes.len() as u32;
        }
        for (_, bytes) in data {
            body.extend(bytes);
        }
        let mut file = vec![0; RAW];
        file[..2].copy_from_slice(b"MZ");
        file[0x3C] = 0x80;
        file[0x80..0x84].copy_from_slice(b"PE\0\0");
        file[0x86] = 1;
        file[0x94] = 240;
        file[0x98..0x9A].copy_from_slice(&0x20Bu16.to_le_bytes());
        file[0x98 + 128..0x98 + 132].copy_from_slice(&ADDRESS.to_le_bytes());
        let section = 0x98 + 240;
        file[section + 12..section + 24].copy_from_slice(&words(&[ADDRESS, body.len() as u32, RAW as u32]));
        file.extend(body);
        file
    }

    fn all_programs() -> Vec<(u32, Vec<u8>)> {
        let mut all: Vec<(u32, Vec<u8>)> = Vec::new();
        for quality in [false, true] {
            for shader in Shader::ALL {
                let id = shader.resource(quality);
                if !all.iter().any(|(found, _)| *found == id) {
                    all.push((id, program_for(shader.interface(quality))));
                }
            }
        }
        all
    }

    #[test]
    fn the_numbers_of_the_two_models_fill_the_files_range() {
        // 255 to 302 are LSFG 3.1's: 48 programs, the first two of both models.
        let mut ids: Vec<u32> = all_programs().into_iter().map(|(id, _)| id).collect();
        ids.sort_unstable();
        assert_eq!(ids, (255..=302).collect::<Vec<_>>());
        for (i, shader) in Shader::ALL.into_iter().enumerate() {
            assert_eq!(shader.index(), i, "{shader:?}");
        }
    }

    #[test]
    fn a_file_with_every_program_gives_both_models() {
        let all = all_programs();
        let [fast, quality] = programs(&pe(&all)).expect("both models");
        assert_eq!((fast.len(), quality.len()), (SHADERS, SHADERS));
        let of = |id: u32| &all.iter().find(|(found, _)| *found == id).unwrap().1;
        assert_eq!(&fast[Shader::Change(4).index()], of(302));
        assert_eq!(&quality[Shader::Change(4).index()], of(279));
        assert_eq!(&quality[Shader::Second(1).index()], of(263));
    }

    #[test]
    fn a_missing_or_another_program_is_refused_by_its_number() {
        let mut all = all_programs();
        all.retain(|(id, _)| *id != 288);
        assert!(programs(&pe(&all)).unwrap_err().contains("no shader 288"));
        let mut all = all_programs();
        all.iter_mut().find(|(id, _)| *id == 274).unwrap().1 = program(&[(2, 0), (4, 0)], 8);
        assert!(programs(&pe(&all)).unwrap_err().contains("shader 274 is not the one"));
    }

    #[test]
    fn a_damaged_file_is_refused_at_any_length() {
        let file = pe(&all_programs());
        for length in (0..file.len()).step_by(61) {
            assert!(programs(&file[..length]).is_err(), "{length} bytes");
        }
        assert!(programs(b"MZ, but text").is_err());
    }

    #[test]
    fn the_variable_names_the_folder_or_the_file_and_is_then_the_only_place() {
        let exe = Path::new("larp");
        let steam = || Some(PathBuf::from("programs"));
        let folder = places(Some("mine".into()), Some(exe), steam());
        assert_eq!(folder, [Path::new("mine").join("Lossless.dll")]);
        let file = places(Some("mine/Other.DLL".into()), Some(exe), steam());
        assert_eq!(file, [PathBuf::from("mine/Other.DLL")]);
        let unset = places(None, Some(exe), steam());
        assert_eq!(unset.len(), 2);
        assert_eq!(unset[0], exe.join("lsfg").join("Lossless.dll"));
        assert!(unset[1].starts_with("programs"));
    }
}
