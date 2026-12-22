//! `export-all`: unpacks every live entry of one or more package families in bulk.
//! Sounds → wav/ogg/opus, textures and lightmaps → DDS (all mips), models → glTF (no baked
//! materials: their textures are exported on their own), everything else → the raw decompressed
//! parts (`.h` header, `.b` body, `.f` full). Resumable: an entry whose output exists is skipped.

use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::time::Instant;

use anyhow::{Context, Result};
use wf_unpack::audio::{self, KIND_AUDIO};
use wf_unpack::cache::Package;
use wf_unpack::gltf;
use wf_unpack::header::CommonHeader;
use wf_unpack::model::{KIND_SKINNED, KIND_STATIC, Model, ModelHeader};
use wf_unpack::texture::{Texture, TextureHeader};

fn rel(name: &str) -> Option<PathBuf> {
    let rel = Path::new(name.trim_start_matches('/'));
    rel.components()
        .all(|c| matches!(c, Component::Normal(_)))
        .then(|| rel.to_path_buf())
}

fn with_ext(p: &Path, ext: &str) -> PathBuf {
    let mut s = p.as_os_str().to_owned();
    s.push(".");
    s.push(ext);
    PathBuf::from(s)
}

#[derive(Default)]
struct Stats {
    done: AtomicUsize,
    skipped: AtomicUsize,
    sounds: AtomicUsize,
    textures: AtomicUsize,
    models: AtomicUsize,
    raw: AtomicUsize,
    failed_convert: AtomicUsize,
    errors: AtomicUsize,
    bytes: AtomicU64,
}

pub fn export_all(
    game: &Path,
    families: &[String],
    out: &Path,
    threads: usize,
    filter: Option<&str>,
) -> Result<()> {
    fs::create_dir_all(out)?;
    for family in families {
        let started = Instant::now();
        let head = Package::open_in(game, &format!("H.{family}"))?
            .with_context(|| format!("no H.{family} in {}", game.display()))?;
        let entries: Vec<String> = head
            .toc
            .live_entries()
            .filter(|e| filter.is_none_or(|f| wf_unpack::toc::glob_match(f, &e.path)))
            .map(|e| e.path.clone())
            .collect();
        drop(head);
        let total = entries.len();
        eprintln!("{family}: {total} entries, {threads} threads");
        let stats = Stats::default();
        let errors = Mutex::new(
            fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(out.join(format!("errors-{family}.log")))?,
        );
        let next = AtomicUsize::new(0);
        std::thread::scope(|s| -> Result<()> {
            let mut handles = Vec::new();
            for _ in 0..threads.max(1) {
                handles.push(s.spawn(|| -> Result<()> {
                    let mut h = Package::open_in(game, &format!("H.{family}"))?.unwrap();
                    let mut b = Package::open_in(game, &format!("B.{family}"))?;
                    let mut f = Package::open_in(game, &format!("F.{family}"))?;
                    loop {
                        let i = next.fetch_add(1, Relaxed);
                        let Some(path) = entries.get(i) else { return Ok(()) };
                        if let Err(e) = one(family, path, &mut h, &mut b, &mut f, out, &stats) {
                            stats.errors.fetch_add(1, Relaxed);
                            use std::io::Write;
                            let _ = writeln!(errors.lock().unwrap(), "{path}: {e:#}");
                        }
                        let n = stats.done.fetch_add(1, Relaxed) + 1;
                        if n % 2000 == 0 || n == total {
                            let secs = started.elapsed().as_secs_f64();
                            eprintln!(
                                "{family}: {n}/{total} ({:.1}%) {:.2} GB written, {:.0}/s, ETA {:.0} min, errors {}",
                                100.0 * n as f64 / total as f64,
                                stats.bytes.load(Relaxed) as f64 / 1e9,
                                n as f64 / secs,
                                (total - n) as f64 / (n as f64 / secs) / 60.0,
                                stats.errors.load(Relaxed)
                            );
                        }
                    }
                }));
            }
            for h in handles {
                h.join().map_err(|_| anyhow::anyhow!("worker panicked"))??;
            }
            Ok(())
        })?;
        let g = |a: &AtomicUsize| a.load(Relaxed);
        println!(
            "{{\"family\":\"{family}\",\"entries\":{total},\"skipped_existing\":{},\"sounds\":{},\"textures\":{},\"models\":{},\"raw\":{},\"conversion_failed_raw_kept\":{},\"errors\":{},\"bytes\":{},\"seconds\":{:.0}}}",
            g(&stats.skipped),
            g(&stats.sounds),
            g(&stats.textures),
            g(&stats.models),
            g(&stats.raw),
            g(&stats.failed_convert),
            g(&stats.errors),
            stats.bytes.load(Relaxed),
            started.elapsed().as_secs_f64()
        );
    }
    Ok(())
}

fn write(path: &Path, data: &[u8], stats: &Stats) -> Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    // Write to a temp name first so an interrupted run never leaves a truncated file that resume trusts
    let tmp = with_ext(path, "part");
    fs::write(&tmp, data).with_context(|| format!("writing {}", tmp.display()))?;
    fs::rename(&tmp, path)?;
    stats.bytes.fetch_add(data.len() as u64, Relaxed);
    Ok(())
}

fn one(
    family: &str,
    path: &str,
    h: &mut Package,
    b: &mut Option<Package>,
    f: &mut Option<Package>,
    out: &Path,
    stats: &Stats,
) -> Result<()> {
    let rel = rel(path).with_context(|| format!("unsafe path {path:?}"))?;
    let done_marker = |dir: &str| out.join(dir).join(family).join(&rel);
    // Resume: each converter's final file (raw writes .h last) marks the entry finished
    let finished = [
        ("sound", "wav"),
        ("sound", "ogg"),
        ("sound", "opus"),
        ("textures", "dds"),
        ("models", "gltf"),
        ("raw", "h"),
    ]
    .iter()
    .any(|(dir, ext)| with_ext(&done_marker(dir), ext).exists());
    if finished {
        stats.skipped.fetch_add(1, Relaxed);
        return Ok(());
    }
    let head = h.read_path(path)?.unwrap_or_default();
    let read = |p: &mut Option<Package>| -> Result<Vec<u8>> {
        Ok(match p {
            Some(p) => p.read_path(path)?.unwrap_or_default(),
            None => Vec::new(),
        })
    };
    let (body, full) = (read(b)?, read(f)?);
    let kind = CommonHeader::parse(&head).map(|c| c.kind).ok();

    let converted: Result<bool> = (|| {
        if kind == Some(KIND_AUDIO) {
            let (ext, data) = audio::convert(&head, &body, &full)?;
            write(&with_ext(&done_marker("sound"), ext), &data, stats)?;
            stats.sounds.fetch_add(1, Relaxed);
            return Ok(true);
        }
        if family == "Texture" || family.starts_with("Texture_") || family == "LightMap" {
            if let Ok(th) = TextureHeader::parse(&head) {
                let tex = Texture::from_parts(th, &body, &full)?;
                write(
                    &with_ext(&done_marker("textures"), "dds"),
                    &tex.to_dds(),
                    stats,
                )?;
                stats.textures.fetch_add(1, Relaxed);
                return Ok(true);
            }
        }
        if kind == Some(KIND_STATIC) || kind == Some(KIND_SKINNED) {
            let model = Model::from_parts(ModelHeader::parse(&head)?, &body, &full)?;
            let lod = model.usable_lod(0)?;
            let scene = wf_unpack::scene::prepare(&model, lod, true)?;
            let names = model.header.materials();
            let materials: Vec<gltf::Material> = (0..model.header.meshes.len().max(names.len()))
                .map(|i| {
                    gltf::Material::named(
                        names.get(i).cloned().unwrap_or_else(|| format!("mesh{i}")),
                    )
                })
                .collect();
            let stem = done_marker("models");
            let name = stem.file_name().unwrap().to_string_lossy().to_string();
            let dir = stem.parent().unwrap();
            // gltf::write puts <name>.gltf and its buffer in `dir`; staged so resume never sees half a model
            let stage = with_ext(&stem, "part.d");
            gltf::write(&scene, &name, &materials, &stage)?;
            for e in fs::read_dir(&stage)? {
                let e = e?;
                stats.bytes.fetch_add(e.metadata()?.len(), Relaxed);
                fs::rename(e.path(), dir.join(e.file_name()))?;
            }
            fs::remove_dir(&stage)?;
            stats.models.fetch_add(1, Relaxed);
            return Ok(true);
        }
        Ok(false)
    })();
    if let Ok(true) = converted {
        return Ok(());
    }
    let raw = done_marker("raw");
    if let Err(e) = &converted {
        stats.failed_convert.fetch_add(1, Relaxed);
        // keep the raw parts and record why conversion failed
        let note = format!("{e:#}\n");
        write(&with_ext(&raw, "convert-error.txt"), note.as_bytes(), stats)?;
    }
    for (ext, data) in [("f", &full), ("b", &body), ("h", &head)] {
        if !data.is_empty() {
            write(&with_ext(&raw, ext), data, stats)?;
        }
    }
    stats.raw.fetch_add(1, Relaxed);
    converted.map(|_| ())
}
