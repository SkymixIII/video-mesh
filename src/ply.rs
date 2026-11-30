//! Conversion du PLY texturé écrit par OpenMVS (`TextureMesh --export-type ply`) en OBJ + MTL
//! ou en GLB.
//!
//! On passe par le PLY car l'export OBJ intégré à OpenMVS 2.3 plante sur certaines
//! configurations. Les coordonnées de texture du PLY sont déjà normalisées avec l'axe V
//! vers le haut, comme l'attend le format OBJ.

use anyhow::{Context, Result, bail};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

#[derive(Debug, Default)]
pub struct TexturedMesh {
    pub positions: Vec<[f32; 3]>,
    /// Triangles (indices de sommets).
    pub faces: Vec<[u32; 3]>,
    /// Coordonnées de texture par coin de triangle (3 par face), vide si aucune.
    pub uvs: Vec<[f32; 2]>,
    /// Numéro de texture par face, vide si une seule texture.
    pub tex_index: Vec<u8>,
    /// Fichiers de texture (relatifs au PLY).
    pub textures: Vec<String>,
}

#[derive(Clone, Copy, Debug)]
enum Ty {
    I8,
    U8,
    I16,
    U16,
    I32,
    U32,
    F32,
    F64,
}

impl Ty {
    fn parse(s: &str) -> Result<Ty> {
        Ok(match s {
            "char" | "int8" => Ty::I8,
            "uchar" | "uint8" => Ty::U8,
            "short" | "int16" => Ty::I16,
            "ushort" | "uint16" => Ty::U16,
            "int" | "int32" => Ty::I32,
            "uint" | "uint32" => Ty::U32,
            "float" | "float32" => Ty::F32,
            "double" | "float64" => Ty::F64,
            _ => bail!("type PLY inconnu : {s}"),
        })
    }
    fn size(self) -> usize {
        match self {
            Ty::I8 | Ty::U8 => 1,
            Ty::I16 | Ty::U16 => 2,
            Ty::I32 | Ty::U32 | Ty::F32 => 4,
            Ty::F64 => 8,
        }
    }
    fn read(self, b: &[u8]) -> f64 {
        match self {
            Ty::I8 => b[0] as i8 as f64,
            Ty::U8 => b[0] as f64,
            Ty::I16 => i16::from_le_bytes([b[0], b[1]]) as f64,
            Ty::U16 => u16::from_le_bytes([b[0], b[1]]) as f64,
            Ty::I32 => i32::from_le_bytes(b[..4].try_into().unwrap()) as f64,
            Ty::U32 => u32::from_le_bytes(b[..4].try_into().unwrap()) as f64,
            Ty::F32 => f32::from_le_bytes(b[..4].try_into().unwrap()) as f64,
            Ty::F64 => f64::from_le_bytes(b[..8].try_into().unwrap()),
        }
    }
}

#[derive(Debug)]
enum Prop {
    Scalar(String, Ty),
    List(String, Ty, Ty),
}

/// Lit un PLY binaire little-endian (le format écrit par OpenMVS), remis à l'endroit.
pub fn read_ply(path: &Path) -> Result<TexturedMesh> {
    let data = std::fs::read(path).with_context(|| format!("lecture de {}", path.display()))?;
    let end = data.windows(11).position(|w| w == b"end_header\n").context("en-tête PLY invalide")? + 11;
    let header = String::from_utf8_lossy(&data[..end]);
    let mut elements: Vec<(String, usize, Vec<Prop>)> = Vec::new();
    let mut mesh = TexturedMesh::default();
    for line in header.lines() {
        let t: Vec<&str> = line.split_whitespace().collect();
        match t.as_slice() {
            ["format", f, ..] if *f != "binary_little_endian" => bail!("PLY {f} non pris en charge"),
            ["comment", "TextureFile", name @ ..] => mesh.textures.push(name.join(" ")),
            ["element", name, n] => elements.push((name.to_string(), n.parse()?, Vec::new())),
            ["property", "list", c, i, name] => {
                elements.last_mut().context("PLY")?.2.push(Prop::List(name.to_string(), Ty::parse(c)?, Ty::parse(i)?))
            }
            ["property", ty, name] => {
                elements.last_mut().context("PLY")?.2.push(Prop::Scalar(name.to_string(), Ty::parse(ty)?))
            }
            _ => {}
        }
    }
    let mut pos = end;
    let mut take = |n: usize| -> Result<&[u8]> {
        let s = data.get(pos..pos + n).context("PLY tronqué")?;
        pos += n;
        Ok(s)
    };
    for (name, count, props) in &elements {
        for _ in 0..*count {
            let mut v = [0f32; 3];
            for p in props {
                match p {
                    Prop::Scalar(pn, ty) => {
                        let x = ty.read(take(ty.size())?) as f32;
                        match (name.as_str(), pn.as_str()) {
                            ("vertex", "x") => v[0] = x,
                            ("vertex", "y") => v[1] = x,
                            ("vertex", "z") => v[2] = x,
                            ("face", "texnumber") => mesh.tex_index.push(x as u8),
                            _ => {}
                        }
                    }
                    Prop::List(pn, cty, ity) => {
                        let n = cty.read(take(cty.size())?) as usize;
                        let mut vals = Vec::with_capacity(n);
                        for _ in 0..n {
                            vals.push(ity.read(take(ity.size())?));
                        }
                        match (name.as_str(), pn.as_str()) {
                            ("face", "vertex_indices" | "vertex_index") => {
                                // polygone éventuel : éventail de triangles
                                for k in 1..n.saturating_sub(1) {
                                    mesh.faces.push([vals[0] as u32, vals[k] as u32, vals[k + 1] as u32]);
                                }
                            }
                            ("face", "texcoord") if n == 6 => {
                                for k in 0..3 {
                                    mesh.uvs.push([vals[2 * k] as f32, vals[2 * k + 1] as f32]);
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
            if name == "vertex" {
                // COLMAP : axe Y vers le bas, Z vers l'avant. Rotation de 180° autour de X
                // pour que la scène soit à l'endroit (Y vers le haut) dans les logiciels 3D.
                mesh.positions.push([v[0], -v[1], -v[2]]);
            }
        }
    }
    if mesh.uvs.len() != mesh.faces.len() * 3 {
        mesh.uvs.clear();
    }
    if mesh.tex_index.len() != mesh.faces.len() {
        mesh.tex_index.clear();
    }
    Ok(mesh)
}

/// Écrit `stem.obj`, `stem.mtl` et copie les textures à côté. Retourne le chemin de l'OBJ.
pub fn write_obj(mesh: &TexturedMesh, ply_dir: &Path, out_dir: &Path, stem: &str) -> Result<PathBuf> {
    std::fs::create_dir_all(out_dir)?;
    let obj_path = out_dir.join(format!("{stem}.obj"));
    let mtl_name = format!("{stem}.mtl");
    let mut tex_names = Vec::new();
    for (i, t) in mesh.textures.iter().enumerate() {
        let src = ply_dir.join(t);
        let ext = src.extension().and_then(|e| e.to_str()).unwrap_or("png");
        let name = format!("{stem}_texture_{i}.{ext}");
        std::fs::copy(&src, out_dir.join(&name)).with_context(|| format!("copie de la texture {}", src.display()))?;
        tex_names.push(name);
    }
    let has_tex = !mesh.uvs.is_empty() && !tex_names.is_empty();

    let mut mtl = BufWriter::new(std::fs::File::create(out_dir.join(&mtl_name))?);
    for (i, t) in tex_names.iter().enumerate() {
        writeln!(mtl, "newmtl material_{i}\nKa 1 1 1\nKd 1 1 1\nKs 0 0 0\nillum 1\nmap_Kd {t}\n")?;
    }
    mtl.flush()?;

    let mut w = BufWriter::with_capacity(1 << 20, std::fs::File::create(&obj_path)?);
    writeln!(w, "# video-mesh : {} sommets, {} triangles", mesh.positions.len(), mesh.faces.len())?;
    if has_tex {
        writeln!(w, "mtllib {mtl_name}")?;
    }
    for p in &mesh.positions {
        writeln!(w, "v {} {} {}", p[0], p[1], p[2])?;
    }
    if has_tex {
        for uv in &mesh.uvs {
            writeln!(w, "vt {} {}", uv[0], uv[1])?;
        }
        // faces regroupées par texture
        let ntex = tex_names.len();
        for t in 0..ntex {
            writeln!(w, "usemtl material_{t}")?;
            for (fi, f) in mesh.faces.iter().enumerate() {
                let ti = mesh.tex_index.get(fi).copied().unwrap_or(0) as usize;
                if ti.min(ntex - 1) != t {
                    continue;
                }
                let b = fi * 3 + 1;
                writeln!(w, "f {}/{} {}/{} {}/{}", f[0] + 1, b, f[1] + 1, b + 1, f[2] + 1, b + 2)?;
            }
        }
    } else {
        for f in &mesh.faces {
            writeln!(w, "f {} {} {}", f[0] + 1, f[1] + 1, f[2] + 1)?;
        }
    }
    w.flush()?;
    Ok(obj_path)
}

/// Écrit un GLB (glTF binaire) autonome : géométrie + textures intégrées.
/// Un sommet par coin de triangle (le mesh n'a pas besoin d'être optimisé).
pub fn write_glb(mesh: &TexturedMesh, ply_dir: &Path, path: &Path) -> Result<()> {
    use serde_json::json;
    let has_tex = !mesh.uvs.is_empty() && !mesh.textures.is_empty();
    let ntex = if has_tex { mesh.textures.len() } else { 1 };
    let mut bin: Vec<u8> = Vec::new();
    let mut views = Vec::new();
    let mut accessors = Vec::new();
    let mut prims = Vec::new();
    let mut push_view = |bin: &mut Vec<u8>, data: &[u8], target: Option<u32>| -> usize {
        while bin.len() % 4 != 0 {
            bin.push(0);
        }
        let mut v = json!({"buffer": 0, "byteOffset": bin.len(), "byteLength": data.len()});
        if let Some(t) = target {
            v["target"] = json!(t);
        }
        bin.extend_from_slice(data);
        views.push(v);
        views.len() - 1
    };
    for t in 0..ntex {
        let faces: Vec<usize> = (0..mesh.faces.len())
            .filter(|&fi| (mesh.tex_index.get(fi).copied().unwrap_or(0) as usize).min(ntex - 1) == t)
            .collect();
        if faces.is_empty() {
            continue;
        }
        let mut pos = Vec::with_capacity(faces.len() * 36);
        let mut uv = Vec::with_capacity(faces.len() * 24);
        let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
        for &fi in &faces {
            for c in 0..3 {
                let p = mesh.positions[mesh.faces[fi][c] as usize];
                for k in 0..3 {
                    lo[k] = lo[k].min(p[k]);
                    hi[k] = hi[k].max(p[k]);
                    pos.extend_from_slice(&p[k].to_le_bytes());
                }
                if has_tex {
                    let q = mesh.uvs[fi * 3 + c];
                    // glTF : origine des UV en haut à gauche
                    uv.extend_from_slice(&q[0].to_le_bytes());
                    uv.extend_from_slice(&(1.0 - q[1]).to_le_bytes());
                }
            }
        }
        let count = faces.len() * 3;
        let pv = push_view(&mut bin, &pos, Some(34962));
        accessors.push(
            json!({"bufferView": pv, "componentType": 5126, "count": count, "type": "VEC3", "min": lo, "max": hi}),
        );
        let mut attrs = json!({"POSITION": accessors.len() - 1});
        if has_tex {
            let uvv = push_view(&mut bin, &uv, Some(34962));
            accessors.push(json!({"bufferView": uvv, "componentType": 5126, "count": count, "type": "VEC2"}));
            attrs["TEXCOORD_0"] = json!(accessors.len() - 1);
        }
        let mut prim = json!({"attributes": attrs, "mode": 4});
        if has_tex {
            prim["material"] = json!(t);
        }
        prims.push(prim);
    }
    let mut doc = json!({
        "asset": {"version": "2.0", "generator": "video-mesh"},
        "scene": 0,
        "scenes": [{"nodes": [0]}],
        "nodes": [{"mesh": 0}],
        "meshes": [{"primitives": prims}],
    });
    if has_tex {
        let mut images = Vec::new();
        for t in &mesh.textures {
            let src = ply_dir.join(t);
            let data = std::fs::read(&src).with_context(|| format!("lecture de la texture {}", src.display()))?;
            let mime = if t.to_ascii_lowercase().ends_with(".png") { "image/png" } else { "image/jpeg" };
            let v = push_view(&mut bin, &data, None);
            images.push(json!({"bufferView": v, "mimeType": mime}));
        }
        let n = images.len();
        doc["images"] = json!(images);
        doc["samplers"] = json!([{"magFilter": 9729, "minFilter": 9987}]);
        doc["textures"] = json!((0..n).map(|i| json!({"source": i, "sampler": 0})).collect::<Vec<_>>());
        doc["materials"] = json!((0..n).map(|i| json!({
            "pbrMetallicRoughness": {"baseColorTexture": {"index": i}, "metallicFactor": 0.0, "roughnessFactor": 1.0},
            "doubleSided": true
        })).collect::<Vec<_>>());
    }
    while bin.len() % 4 != 0 {
        bin.push(0);
    }
    doc["bufferViews"] = json!(views);
    doc["accessors"] = json!(accessors);
    doc["buffers"] = json!([{"byteLength": bin.len()}]);
    let mut js = serde_json::to_vec(&doc)?;
    while js.len() % 4 != 0 {
        js.push(b' ');
    }
    let total = 12 + 8 + js.len() + 8 + bin.len();
    let mut w = BufWriter::new(std::fs::File::create(path)?);
    w.write_all(b"glTF")?;
    w.write_all(&2u32.to_le_bytes())?;
    w.write_all(&(total as u32).to_le_bytes())?;
    w.write_all(&(js.len() as u32).to_le_bytes())?;
    w.write_all(b"JSON")?;
    w.write_all(&js)?;
    w.write_all(&(bin.len() as u32).to_le_bytes())?;
    w.write_all(b"BIN\0")?;
    w.write_all(&bin)?;
    w.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_minimal_ply() {
        let dir = std::env::temp_dir().join(format!("vm_ply_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut d = b"ply\nformat binary_little_endian 1.0\ncomment TextureFile t0.png\nelement vertex 3\nproperty float x\nproperty float y\nproperty float z\nelement face 1\nproperty list uchar uint vertex_indices\nproperty list uchar float texcoord\nend_header\n".to_vec();
        for v in [[0f32, 0., 0.], [1., 0., 0.], [0., 1., 0.]] {
            for x in v {
                d.extend(x.to_le_bytes());
            }
        }
        d.push(3);
        for i in [0u32, 1, 2] {
            d.extend(i.to_le_bytes());
        }
        d.push(6);
        for x in [0f32, 0., 1., 0., 0., 1.] {
            d.extend(x.to_le_bytes());
        }
        std::fs::write(dir.join("m.ply"), d).unwrap();
        std::fs::write(dir.join("t0.png"), b"png").unwrap();
        let m = read_ply(&dir.join("m.ply")).unwrap();
        assert_eq!((m.positions.len(), m.faces.len(), m.uvs.len()), (3, 1, 3));
        let obj = write_obj(&m, &dir, &dir.join("out"), "mesh").unwrap();
        let s = std::fs::read_to_string(obj).unwrap();
        assert!(s.contains("f 1/1 2/2 3/3"));
        assert!(dir.join("out/mesh_texture_0.png").exists());
        write_glb(&m, &dir, &dir.join("out/mesh.glb")).unwrap();
        let g = std::fs::read(dir.join("out/mesh.glb")).unwrap();
        assert_eq!(&g[..4], b"glTF");
        assert_eq!(u32::from_le_bytes(g[8..12].try_into().unwrap()) as usize, g.len());
        std::fs::remove_dir_all(dir).ok();
    }
}
