use std::env;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use brotli::enc::BrotliEncoderParams;
use flate2::write::GzEncoder;
use flate2::Compression;
use sha2::{Digest, Sha256};

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let assets_dir = manifest_dir.join("assets");
    let embedded_dir = out_dir.join("embedded");

    println!("cargo::rerun-if-changed={}", assets_dir.display());

    if embedded_dir.exists() {
        fs::remove_dir_all(&embedded_dir).expect("clean embedded dir");
    }
    fs::create_dir_all(&embedded_dir).expect("create embedded dir");

    let mut files = Vec::new();
    if assets_dir.exists() {
        collect_files(&assets_dir, &mut files);
    }
    files.sort();

    let mut generated = String::new();
    generated.push_str("pub static ASSETS: &[EmbeddedAsset] = &[\n");

    for (idx, file_path) in files.iter().enumerate() {
        println!("cargo::rerun-if-changed={}", file_path.display());

        let rel = file_path
            .strip_prefix(&assets_dir)
            .expect("strip assets prefix");
        let web_path = format!(
            "/{}",
            rel.components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/")
        );

        let raw = fs::read(file_path).expect("read asset file");

        let br_quality = if file_path.extension().and_then(|e| e.to_str()) == Some("wasm") {
            9
        } else {
            6
        };
        let mut br_buf = Vec::new();
        {
            let params = BrotliEncoderParams {
                quality: br_quality,
                lgwin: 22,
                ..Default::default()
            };
            let mut cursor = std::io::Cursor::new(&raw);
            brotli::BrotliCompress(&mut cursor, &mut br_buf, &params)
                .expect("brotli compress asset");
        }

        let mut gz_buf = Vec::new();
        {
            let mut encoder = GzEncoder::new(&mut gz_buf, Compression::default());
            encoder.write_all(&raw).expect("gzip write asset");
            encoder.finish().expect("gzip finish asset");
        }

        let digest = Sha256::digest(&raw);
        let etag = format!("\"{}\"", hex::encode(digest));
        let content_type = guess_content_type(file_path);
        let is_immutable = web_path.starts_with("/vendor/")
            || (web_path.starts_with("/velvet-frontend-")
                && (web_path.ends_with(".wasm") || web_path.ends_with(".js")));

        let raw_file = embedded_dir.join(format!("asset_{idx}.raw"));
        let br_file = embedded_dir.join(format!("asset_{idx}.br"));
        let gz_file = embedded_dir.join(format!("asset_{idx}.gz"));

        fs::write(&raw_file, &raw).expect("write raw asset");
        fs::write(&br_file, &br_buf).expect("write br asset");
        fs::write(&gz_file, &gz_buf).expect("write gz asset");

        generated.push_str(&format!(
            "    EmbeddedAsset {{\n\
             \x20       path: {web_path:?},\n\
             \x20       content_type: {content_type:?},\n\
             \x20       etag: {etag:?},\n\
             \x20       raw: include_bytes!({raw_path:?}),\n\
             \x20       br: include_bytes!({br_path:?}),\n\
             \x20       gz: include_bytes!({gz_path:?}),\n\
             \x20       is_immutable: {is_immutable},\n\
             \x20   }},\n",
            raw_path = raw_file.to_string_lossy(),
            br_path = br_file.to_string_lossy(),
            gz_path = gz_file.to_string_lossy(),
        ));
    }

    generated.push_str("];\n");

    let out_rs = out_dir.join("generated_assets.rs");
    fs::write(&out_rs, generated).expect("write generated_assets.rs");
}

fn collect_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let entries = fs::read_dir(dir).expect("read assets dir");
    for entry in entries {
        let entry = entry.expect("dir entry");
        let path = entry.path();
        if path.is_dir() {
            collect_files(&path, out);
        } else if path.is_file() {
            out.push(path);
        }
    }
}

fn guess_content_type(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("html") | Some("htm") => "text/html; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("js") | Some("mjs") => "application/javascript; charset=utf-8",
        Some("json") => "application/json; charset=utf-8",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("jpg") | Some("jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("ico") => "image/x-icon",
        Some("woff2") => "font/woff2",
        Some("woff") => "font/woff",
        Some("wasm") => "application/wasm",
        Some("txt") => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}
