//! Pure-Rust build script that renders Logo A (16/32/48/256px supersampled anti-aliased)
//! and embeds it directly as a Win32 RT_ICON + RT_GROUP_ICON `.res` resource into MouseInc-X.exe.

use std::{
    collections::BTreeSet,
    env,
    error::Error,
    fmt::Write,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

fn bongocat_models_dir() -> Result<PathBuf, Box<dyn Error>> {
    let output = Command::new(env::var("CARGO")?)
        .args([
            "metadata",
            "--format-version",
            "1",
            "--offline",
            "--locked",
            "--no-default-features",
            "--filter-platform",
        ])
        .arg(env::var("TARGET")?)
        .output()?;
    if !output.status.success() {
        return Err(format!(
            "cargo metadata failed ({}): {}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        )
        .into());
    }
    let metadata: serde_json::Value = serde_json::from_slice(&output.stdout)?;
    let packages: Vec<_> = metadata["packages"]
        .as_array()
        .ok_or("cargo metadata missing packages")?
        .iter()
        .filter(|package| package["name"] == "bongocat-model")
        .collect();
    let [package] = packages.as_slice() else {
        return Err("expected exactly one bongocat-model dependency".into());
    };
    let manifest = package["manifest_path"]
        .as_str()
        .ok_or("bongocat-model missing manifest_path")?;
    let root = Path::new(manifest)
        .ancestors()
        .nth(3)
        .ok_or("invalid bongocat-model manifest path")?;
    Ok(root.join("resources/models"))
}

fn collect_model_files(
    root: &Path,
    relative: &str,
    files: &mut BTreeSet<String>,
) -> Result<(), Box<dyn Error>> {
    let path = root.join(relative);
    let metadata = fs::symlink_metadata(&path)
        .map_err(|error| format!("cannot inspect {}: {error}", path.display()))?;
    if metadata.is_symlink() {
        return Ok(());
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const HIDDEN_OR_REPARSE_POINT: u32 = 0x2 | 0x400;
        if metadata.file_attributes() & HIDDEN_OR_REPARSE_POINT != 0 {
            return Ok(());
        }
    }
    if metadata.is_dir() {
        for entry in fs::read_dir(&path)? {
            let name = entry?.file_name();
            let name = name.to_str().ok_or("non-UTF-8 BongoCat resource name")?;
            if !name.starts_with('.') {
                collect_model_files(root, &format!("{relative}/{name}"), files)?;
            }
        }
    } else if metadata.is_file()
        && matches!(
            path.extension().and_then(|ext| ext.to_str()),
            Some("json" | "moc3" | "png" | "flac")
        )
    {
        files.insert(relative.to_owned());
    }
    Ok(())
}

fn embed_bongocat_models(out_dir: &Path) -> Result<(), Box<dyn Error>> {
    println!("cargo:rerun-if-changed=Cargo.toml");
    println!("cargo:rerun-if-changed=Cargo.lock");
    let root = bongocat_models_dir()?;
    let mut files = BTreeSet::new();
    for model in ["standard", "keyboard", "gamepad"] {
        println!("cargo:rerun-if-changed={}", root.join(model).display());
        collect_model_files(&root, model, &mut files)?;
        for required in ["cat.model3.json", "resources/cover.png"] {
            let name = format!("{model}/{required}");
            if !files.contains(&name) {
                return Err(
                    format!("missing BongoCat resource {}", root.join(name).display()).into(),
                );
            }
        }
    }
    let mut source = String::from("&[\n");
    for name in files {
        let path = root.join(&name);
        writeln!(source, "    ({name:?}, include_bytes!({path:?}) as &[u8]),")?;
    }
    source.push_str("]\n");
    fs::write(out_dir.join("bongocat_models.rs"), source)?;
    Ok(())
}

fn dist_to_segment(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let vx = bx - ax;
    let vy = by - ay;
    let wx = px - ax;
    let wy = py - ay;
    let len2 = vx * vx + vy * vy;
    let t = if len2 > 0.0 {
        ((wx * vx + wy * vy) / len2).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let dx = px - (ax + vx * t);
    let dy = py - (ay + vy * t);
    dx.hypot(dy)
}

fn point_in_rounded_rect(x: f32, y: f32, min: f32, max: f32, r: f32) -> bool {
    if x < min || x > max || y < min || y > max {
        return false;
    }
    let cx = x.clamp(min + r, max - r);
    let cy = y.clamp(min + r, max - r);
    (x - cx).hypot(y - cy) <= r
}

fn point_in_poly(px: f32, py: f32, pts: &[(f32, f32)]) -> bool {
    let mut inside = false;
    let mut j = pts.len() - 1;
    for i in 0..pts.len() {
        let (xi, yi) = pts[i];
        let (xj, yj) = pts[j];
        if ((yi > py) != (yj > py)) && (px < (xj - xi) * (py - yi) / (yj - yi) + xi) {
            inside = !inside;
        }
        j = i;
    }
    inside
}

fn sample_logo_a(x: f32, y: f32) -> [f32; 4] {
    if !point_in_rounded_rect(x, y, 2.0, 62.0, 15.0) {
        return [0.0, 0.0, 0.0, 0.0];
    }
    // Base Graphite badge (#1d2228)
    let mut r = 0x1d as f32 / 255.0;
    let mut g = 0x22 as f32 / 255.0;
    let mut b = 0x28 as f32 / 255.0;

    let blend = |r: &mut f32, g: &mut f32, b: &mut f32, sr: f32, sg: f32, sb: f32, a: f32| {
        *r = *r * (1.0 - a) + sr * a;
        *g = *g * (1.0 - a) + sg * a;
        *b = *b * (1.0 - a) + sb * a;
    };

    // Emerald accent (#10b981)
    let (ar, ag, ab) = (
        0x10 as f32 / 255.0,
        0xb9 as f32 / 255.0,
        0x81 as f32 / 255.0,
    );

    // 4 segmented outer arcs with round caps (r = 20, stroke half-width = 2.45)
    let dx = x - 32.0;
    let dy = y - 32.0;
    let rad = dx.hypot(dy);
    let ang = dy.atan2(dx).to_degrees();
    let norm_ang = |d: f32| {
        if d < -180.0 {
            d + 360.0
        } else if d > 180.0 {
            d - 360.0
        } else {
            d
        }
    };
    for (s_deg, e_deg, alpha) in [
        (-74.0f32, -17.0f32, 0.96f32),
        (7.0, 58.0, 0.75),
        (82.0, 132.0, 0.56),
        (155.0, 205.0, 0.42),
    ] {
        let mut a = ang;
        if s_deg > 100.0 && a < 0.0 {
            a += 360.0;
        }
        let in_arc = a >= s_deg && a <= e_deg && (rad - 20.0).abs() <= 2.45;
        let (ss, sc) = norm_ang(s_deg).to_radians().sin_cos();
        let (es, ec) = norm_ang(e_deg).to_radians().sin_cos();
        let cap1 = (x - (32.0 + 20.0 * sc)).hypot(y - (32.0 + 20.0 * ss)) <= 2.45;
        let cap2 = (x - (32.0 + 20.0 * ec)).hypot(y - (32.0 + 20.0 * es)) <= 2.45;
        if in_arc || cap1 || cap2 {
            blend(&mut r, &mut g, &mut b, ar, ag, ab, alpha);
        }
    }

    // Crisp piercing cursor polygon (#f3f5f7)
    let arrow = [(16.0, 14.0), (44.0, 26.5), (31.5, 31.2), (26.8, 44.0)];
    let mut on_edge = false;
    for i in 0..arrow.len() {
        let (ax, ay) = arrow[i];
        let (bx, by) = arrow[(i + 1) % arrow.len()];
        if dist_to_segment(x, y, ax, ay, bx, by) < 0.2 {
            on_edge = true;
        }
    }
    if point_in_poly(x, y, &arrow) || on_edge {
        r = 0xf3 as f32 / 255.0;
        g = 0xf5 as f32 / 255.0;
        b = 0xf7 as f32 / 255.0;
    }

    // Precision emerald dot at (42, 42)
    if (x - 42.0).hypot(y - 42.0) <= 3.6 {
        r = ar;
        g = ag;
        b = ab;
    }

    [r, g, b, 1.0]
}

fn render_dib(size: u32) -> Vec<u8> {
    let mut dib = Vec::new();
    let mask_stride = (size as usize).div_ceil(32) * 4;
    let xor_size = size * size * 4;
    let and_size = (mask_stride * size as usize) as u32;

    // BITMAPINFOHEADER (40 bytes)
    dib.extend_from_slice(&40u32.to_le_bytes()); // biSize
    dib.extend_from_slice(&(size as i32).to_le_bytes()); // biWidth
    dib.extend_from_slice(&((size * 2) as i32).to_le_bytes()); // biHeight (XOR + AND)
    dib.extend_from_slice(&1u16.to_le_bytes()); // biPlanes
    dib.extend_from_slice(&32u16.to_le_bytes()); // biBitCount
    dib.extend_from_slice(&0u32.to_le_bytes()); // biCompression = BI_RGB
    dib.extend_from_slice(&(xor_size + and_size).to_le_bytes()); // biSizeImage
    dib.extend_from_slice(&0i32.to_le_bytes());
    dib.extend_from_slice(&0i32.to_le_bytes());
    dib.extend_from_slice(&0u32.to_le_bytes());
    dib.extend_from_slice(&0u32.to_le_bytes());

    // 4x4 supersampled bottom-up BGRA pixels
    let ss = 4u32;
    let inv = 1.0 / (ss * ss) as f32;
    for row in (0..size).rev() {
        for col in 0..size {
            let mut acc = [0.0f32; 4];
            for sy in 0..ss {
                for sx in 0..ss {
                    let u = (col as f32 + (sx as f32 + 0.5) / ss as f32) * 64.0 / size as f32;
                    let v = (row as f32 + (sy as f32 + 0.5) / ss as f32) * 64.0 / size as f32;
                    let s = sample_logo_a(u, v);
                    acc[0] += s[0] * s[3];
                    acc[1] += s[1] * s[3];
                    acc[2] += s[2] * s[3];
                    acc[3] += s[3];
                }
            }
            let a = (acc[3] * inv).clamp(0.0, 1.0);
            let (r, g, b) = if a > 0.001 {
                (
                    (acc[0] * inv / a).clamp(0.0, 1.0),
                    (acc[1] * inv / a).clamp(0.0, 1.0),
                    (acc[2] * inv / a).clamp(0.0, 1.0),
                )
            } else {
                (0.0, 0.0, 0.0)
            };
            dib.push((b * 255.0).round() as u8);
            dib.push((g * 255.0).round() as u8);
            dib.push((r * 255.0).round() as u8);
            dib.push((a * 255.0).round() as u8);
        }
    }

    // AND mask (all 0 since 32bpp alpha channel defines transparency)
    dib.resize(dib.len() + and_size as usize, 0);
    dib
}

fn push_res_record(out: &mut Vec<u8>, res_type: u16, res_id: u16, data: &[u8]) {
    let header_size = 32u32;
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(&header_size.to_le_bytes());
    out.extend_from_slice(&0xffffu16.to_le_bytes());
    out.extend_from_slice(&res_type.to_le_bytes());
    out.extend_from_slice(&0xffffu16.to_le_bytes());
    out.extend_from_slice(&res_id.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // DataVersion
    out.extend_from_slice(&0x1030u16.to_le_bytes()); // MemoryFlags (MOVEABLE | PURE | DISCARDABLE)
    out.extend_from_slice(&0x0409u16.to_le_bytes()); // LanguageId (en-US)
    out.extend_from_slice(&0u32.to_le_bytes()); // Version
    out.extend_from_slice(&0u32.to_le_bytes()); // Characteristics
    out.extend_from_slice(data);
    while !out.len().is_multiple_of(4) {
        out.push(0);
    }
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR"));
    embed_bongocat_models(&out_dir).expect("failed to embed BongoCat models");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let version_resource = "packaging/version.rc";
    println!("cargo:rerun-if-changed={version_resource}");
    let version = [
        concat!("MX_VERSION=\"", env!("CARGO_PKG_VERSION"), "\""),
        concat!("MX_MAJOR=", env!("CARGO_PKG_VERSION_MAJOR")),
        concat!("MX_MINOR=", env!("CARGO_PKG_VERSION_MINOR")),
        concat!("MX_PATCH=", env!("CARGO_PKG_VERSION_PATCH")),
    ];
    embed_resource::compile_for(version_resource, ["MouseInc-X"], version)
        .manifest_required()
        .expect("failed to embed Windows file version");

    if env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        println!("cargo:rustc-link-lib=delayimp");
        if env::var_os("CARGO_FEATURE_SETTINGS_UI").is_some() {
            for dll in [
                "d3d11.dll",
                "d3dcompiler_47.dll",
                "dcomp.dll",
                "dwrite.dll",
                "dxgi.dll",
                "gdiplus.dll",
                "uiautomationcore.dll",
                "WINTRUST.dll",
                "comdlg32.dll",
            ] {
                println!("cargo:rustc-link-arg-bin=MouseInc-X=/DELAYLOAD:{dll}");
            }
        }
        for dll in ["dxva2.dll", "wtsapi32.dll"] {
            println!("cargo:rustc-link-arg-bin=MouseInc-X=/DELAYLOAD:{dll}");
        }
    }

    let sizes: &[u32] = &[16, 32, 48, 256];
    let mut res = Vec::new();
    // Standard 32-byte empty Win32 .res header
    res.extend_from_slice(&[
        0, 0, 0, 0, 0x20, 0, 0, 0, 0xff, 0xff, 0, 0, 0xff, 0xff, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        0, 0, 0, 0, 0, 0, 0,
    ]);

    let mut group = Vec::new();
    group.extend_from_slice(&0u16.to_le_bytes()); // idReserved
    group.extend_from_slice(&1u16.to_le_bytes()); // idType = 1 (ICON)
    group.extend_from_slice(&(sizes.len() as u16).to_le_bytes()); // idCount

    for (idx, &sz) in sizes.iter().enumerate() {
        let id = (idx + 1) as u16;
        let dib = render_dib(sz);
        push_res_record(&mut res, 3 /* RT_ICON */, id, &dib);

        let dim = if sz >= 256 { 0u8 } else { sz as u8 };
        group.push(dim); // bWidth
        group.push(dim); // bHeight
        group.push(0); // bColorCount
        group.push(0); // bReserved
        group.extend_from_slice(&1u16.to_le_bytes()); // wPlanes
        group.extend_from_slice(&32u16.to_le_bytes()); // wBitCount
        group.extend_from_slice(&(dib.len() as u32).to_le_bytes()); // dwBytesInRes
        group.extend_from_slice(&id.to_le_bytes()); // nId
    }

    push_res_record(&mut res, 14 /* RT_GROUP_ICON */, 1, &group);

    let res_path = out_dir.join("mouseinc_x_icon.res");
    fs::write(&res_path, &res).expect("write mouseinc_x_icon.res");
    println!("cargo:rustc-link-arg-bin=MouseInc-X={}", res_path.display());
}
