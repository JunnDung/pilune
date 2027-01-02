//! Read local photos for the desktop and the pill. Online-only files in a folder are never downloaded.
use pilune_core::{data::Pic, msg::Event, photo::Source, t};
use std::{
    os::windows::fs::MetadataExt,
    path::{Component, Path, PathBuf, Prefix},
};
use windows::{
    Win32::{
        Storage::FileSystem::GetDriveTypeW,
        System::WindowsProgramming::{DRIVE_FIXED, DRIVE_REMOVABLE},
    },
    core::{HSTRING, w},
};

const LIMIT: u64 = 64 * 1024 * 1024;

pub fn pick(folder: bool) -> Option<Event> {
    let path = if folder {
        crate::folders::pick()?
    } else {
        crate::walls::pick_file(t!(w!("Chọn ảnh"), w!("Choose picture")))?.to_str()?.to_owned()
    };
    let source = Source { path, folder, minutes: 30 };
    let (files, online) = files(&source);
    Some(if !files.is_empty() {
        Event::PhotoPicked(source)
    } else {
        Event::Say(
            if online {
                t!("Ảnh ở đây chỉ có trên mạng. Hãy giữ chúng trên máy này trước.", "Pictures here are online only. Keep them on this device first.")
            } else if folder {
                t!("Thư mục chưa có ảnh nào", "No images in folder")
            } else {
                t!("Không đọc được hình từ file đã chọn", "Could not read selected image")
            }
            .into(),
        )
    })
}

/// The picture at `index`, or the next one that can be read.
pub fn load(source: &Source, index: usize, size: (u32, u32)) -> Option<Pic> {
    let files = files(source).0;
    let start = index.checked_rem(files.len())?;
    files.iter().cycle().skip(start).take(files.len().min(5)).find_map(|path| {
        crate::start_picture::cover(&crate::start_picture::read(path, LIMIT)?, [size.0, size.1])
    })
}

fn local(path: &Path) -> bool {
    let Some(Component::Prefix(prefix)) = path.components().next() else { return false };
    let Prefix::Disk(letter) = prefix.kind() else { return false };
    if !path.is_absolute() || path.components().any(|c| matches!(c, Component::ParentDir)) {
        return false;
    }
    let root = HSTRING::from(format!("{}:\\", char::from(letter)));
    // SAFETY: root is a live, null-terminated drive root.
    matches!(unsafe { GetDriveTypeW(&root) }, DRIVE_FIXED | DRIVE_REMOVABLE)
}

fn picture(p: &Path) -> bool {
    p.extension()
        .and_then(|x| x.to_str())
        .is_some_and(|ext| ["jpg", "jpeg", "png", "webp", "bmp"].iter().any(|s| s.eq_ignore_ascii_case(ext)))
}

/// Pictures ready on this device, and whether others are only online.
fn files(source: &Source) -> (Vec<PathBuf>, bool) {
    let root = Path::new(&source.path);
    if !local(root) {
        return (vec![], false);
    }
    if !source.folder {
        return ((picture(root) && root.is_file()).then(|| root.to_owned()).into_iter().collect(), false);
    }
    let mut online = false;
    let mut files = root
        .read_dir()
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let p = entry.path();
            let meta = entry.metadata().ok().filter(|m| m.is_file() && picture(&p))?;
            let a = meta.file_attributes();
            if crate::sort::is_hidden_or_system(a) {
                return None;
            }
            let here = !crate::sort::is_cloud_only(a);
            online |= !here;
            here.then_some(p)
        })
        .collect::<Vec<_>>();
    files.sort_unstable();
    (files, online)
}

#[test]
fn photo_paths_are_local_and_images_only() {
    assert!(picture(Path::new("sample.JPEG")));
    assert!(!picture(Path::new("sample.jpg.lnk")));
    for p in [r"\\example.invalid\share\a.png", "https://example.invalid/a.jpg", "a.png", r"C:relative.png", r"C:\a\..\b.png"] {
        assert!(!local(Path::new(p)));
    }
}

#[test]
fn a_folder_skips_broken_and_hidden_pictures() {
    use pilune_core::data::Bitmap;
    let dir = std::env::temp_dir().join(format!("pilune-photos-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let _com = crate::icons::ComGuard::init();
    let png = crate::icons::encode_png_wic(&Bitmap { w: 300, h: 120, px: vec![255; 300 * 120 * 4] }).unwrap();
    std::fs::write(dir.join("a.png"), b"broken").unwrap();
    std::fs::write(dir.join("b.png"), &png).unwrap();
    std::fs::write(dir.join("c.txt"), b"text").unwrap();
    let source = Source { path: dir.to_str().unwrap().into(), folder: true, minutes: 30 };
    assert_eq!(files(&source).0.len(), 2);
    for index in [0, 1, 7] {
        let pic = load(&source, index, (80, 40)).unwrap();
        assert_eq!((pic.0.w, pic.0.h), (80, 40));
    }
    std::fs::remove_file(dir.join("b.png")).unwrap();
    assert!(load(&source, 0, (80, 40)).is_none());
    std::fs::remove_dir_all(&dir).unwrap();
    assert!(load(&source, 0, (80, 40)).is_none() && files(&source).0.is_empty());
}
