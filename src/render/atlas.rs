//! Loads the atlas manifest and the raw premultiplied BGRA bitmaps emitted by
//! `tools/build_assets.py`. No image decoder is linked into the binary.

use crate::core::action::ActionId;
use anyhow::{Context, Result, bail};
use serde::Deserialize;
use std::collections::{BTreeMap, HashSet};
use std::path::Path;

const MAX_TEXTURE_SIDE: u32 = 8192;
const MAX_LAYOUT_SIDE: f32 = 4096.0;

#[derive(Clone, Debug, Deserialize)]
pub struct TextureInfo {
    #[allow(dead_code)]
    pub file: String,
    pub raw: String,
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Textures {
    pub keys: TextureInfo,
    pub effects: TextureInfo,
}

#[derive(Clone, Debug, Deserialize)]
pub struct KeyPlacement {
    pub id: String,
    pub x: f32,
    pub y: f32,
    #[allow(dead_code)]
    pub w: f32,
    #[allow(dead_code)]
    pub h: f32,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Layout {
    pub width: f32,
    pub height: f32,
    pub keys: Vec<KeyPlacement>,
}

/// `[x, y, width, height]` in physical atlas pixels.
pub type PixelRect = [u32; 4];

#[derive(Clone, Debug, Deserialize)]
pub struct SpriteFrames {
    pub idle: PixelRect,
    pub lit: PixelRect,
    pub shadow: PixelRect,
    pub glow: PixelRect,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Manifest {
    pub version: u32,
    pub pixel_scale: u32,
    pub body_pad: u32,
    pub effect_pad: u32,
    pub textures: Textures,
    pub layout: Layout,
    pub sprites: BTreeMap<String, SpriteFrames>,
}

impl Manifest {
    pub fn frames(&self, atlas_id: &str) -> Result<&SpriteFrames> {
        self.sprites
            .get(atlas_id)
            .with_context(|| format!("atlas.json 缺少按键 {atlas_id}"))
    }
}

pub struct Atlas {
    pub manifest: Manifest,
    /// Premultiplied BGRA, top-down, `width * height * 4` bytes.
    pub keys: Vec<u8>,
    /// Optional halo layer; `None` degrades to plain idle/lit keycaps.
    pub effects: Option<Vec<u8>>,
}

impl Atlas {
    pub fn load(assets_dir: &Path) -> Result<Self> {
        let keys_dir = assets_dir.join("keys");
        let manifest_path = keys_dir.join("atlas.json");
        let manifest_text = std::fs::read_to_string(&manifest_path)
            .with_context(|| format!("读取 {}", manifest_path.display()))?;
        let manifest: Manifest = serde_json::from_str(&manifest_text)
            .with_context(|| format!("解析 {}", manifest_path.display()))?;
        validate_manifest(&manifest)?;

        let keys = read_raw(&keys_dir, &manifest.textures.keys)?;
        // The halo is cosmetic: a missing or truncated effects atlas must not
        // prevent the overlay from starting.
        let effects = match read_raw(&keys_dir, &manifest.textures.effects) {
            Ok(bytes) => Some(bytes),
            Err(err) => {
                log::warn!("effects atlas unavailable, continuing without glow: {err:#}");
                None
            }
        };
        Ok(Self {
            manifest,
            keys,
            effects,
        })
    }
}

fn validate_manifest(manifest: &Manifest) -> Result<()> {
    if manifest.version != 1 {
        bail!("不支持的图集版本 {}", manifest.version);
    }
    if !(1..=4).contains(&manifest.pixel_scale) {
        bail!("atlas.json pixel_scale 无效: {}", manifest.pixel_scale);
    }
    if !manifest.layout.width.is_finite()
        || !manifest.layout.height.is_finite()
        || manifest.layout.width <= 0.0
        || manifest.layout.height <= 0.0
        || manifest.layout.width > MAX_LAYOUT_SIDE
        || manifest.layout.height > MAX_LAYOUT_SIDE
    {
        bail!("atlas.json 布局尺寸无效");
    }
    validate_texture(&manifest.textures.keys, "keys")?;
    validate_texture(&manifest.textures.effects, "effects")?;

    if manifest.layout.keys.len() != 8 {
        bail!(
            "atlas.json 键位数量必须为 8（当前 {}）",
            manifest.layout.keys.len()
        );
    }
    let mut seen = HashSet::new();
    for placement in &manifest.layout.keys {
        if ActionId::from_atlas_id(&placement.id).is_none() {
            bail!("atlas.json 包含未知键位: {}", placement.id);
        }
        if !seen.insert(placement.id.as_str()) {
            bail!("atlas.json 键位重复: {}", placement.id);
        }
        let frames = manifest.frames(&placement.id)?;
        validate_rect(frames.idle, &manifest.textures.keys, &placement.id, "idle")?;
        validate_rect(frames.lit, &manifest.textures.keys, &placement.id, "lit")?;
        validate_rect(
            frames.shadow,
            &manifest.textures.effects,
            &placement.id,
            "shadow",
        )?;
        validate_rect(
            frames.glow,
            &manifest.textures.effects,
            &placement.id,
            "glow",
        )?;
    }
    Ok(())
}

fn validate_texture(info: &TextureInfo, label: &str) -> Result<()> {
    if info.raw.trim().is_empty() {
        bail!("atlas.json 纹理 {label} 缺少 raw 文件名");
    }
    if info.width == 0
        || info.height == 0
        || info.width > MAX_TEXTURE_SIDE
        || info.height > MAX_TEXTURE_SIDE
    {
        bail!(
            "atlas.json 纹理 {label} 尺寸无效: {}x{}",
            info.width,
            info.height
        );
    }
    Ok(())
}

fn validate_rect(rect: PixelRect, texture: &TextureInfo, id: &str, state: &str) -> Result<()> {
    let [x, y, w, h] = rect;
    if w == 0 || h == 0 {
        bail!("atlas.json 中 {id}:{state} 的 sprite 尺寸为 0");
    }
    if u64::from(x) + u64::from(w) > u64::from(texture.width)
        || u64::from(y) + u64::from(h) > u64::from(texture.height)
    {
        bail!(
            "atlas.json 中 {id}:{state} 的 sprite 超出纹理范围 ({}x{})",
            texture.width,
            texture.height
        );
    }
    Ok(())
}

fn read_raw(keys_dir: &Path, info: &TextureInfo) -> Result<Vec<u8>> {
    let path = keys_dir.join(&info.raw);
    let bytes = std::fs::read(&path).with_context(|| format!("读取 {}", path.display()))?;
    let expected = info.width as usize * info.height as usize * 4;
    if bytes.len() != expected {
        bail!(
            "{} 大小 {} 与 atlas.json 记录的 {}x{} 不一致，请重新运行 tools/build_assets.py 或重新解压 assets",
            path.display(),
            bytes.len(),
            info.width,
            info.height
        );
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_assets_match_manifest() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let atlas = Atlas::load(&root.join("assets")).unwrap();
        assert_eq!(atlas.manifest.pixel_scale, 2);
        assert_eq!(atlas.manifest.layout.keys.len(), 8);
        assert_eq!(atlas.keys.len(), 1664 * 632 * 4);
        assert!(atlas.effects.is_some());
    }
}
