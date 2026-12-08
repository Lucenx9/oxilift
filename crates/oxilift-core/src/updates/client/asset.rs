use super::{source, Arch, Asset};

fn appimage_asset(name: &str) -> bool {
    name.rsplit_once('.')
        .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("appimage"))
}

pub(super) fn asset_arch(name: &str) -> Option<Arch> {
    if !appimage_asset(name) {
        return None;
    }
    const ALIASES: [(Arch, &[&str]); 4] = [
        (Arch::X86_64, &["x86_64", "x86-64", "amd64", "x64"]),
        (Arch::Aarch64, &["aarch64", "arm64"]),
        (Arch::Armhf, &["armhf", "armv7", "armv7l"]),
        (Arch::I686, &["i386", "i686", "x86"]),
    ];
    let name = name.to_ascii_lowercase();
    ALIASES.into_iter().find_map(|(arch, aliases)| {
        aliases
            .iter()
            .any(|alias| has_arch_alias(&name, alias))
            .then_some(arch)
    })
}

fn has_arch_alias(name: &str, alias: &str) -> bool {
    name.match_indices(alias).any(|(start, _)| {
        let tail = &name[start + alias.len()..];
        let word = |c: char| c.is_ascii_alphanumeric();
        !name[..start].ends_with(word)
            && !tail.starts_with(word)
            && (alias != "x86" || !(tail.starts_with("_64") || tail.starts_with("-64")))
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum AssetMatch {
    Image,
    Zsync,
    ReleaseFilename,
}

pub(super) struct AssetPattern<'a> {
    pub(super) pattern: &'a str,
    pub(super) kind: AssetMatch,
}

impl AssetPattern<'_> {
    pub(super) fn find<'a>(&self, assets: &'a [Asset], arch: Arch) -> Option<&'a Asset> {
        assets
            .iter()
            .filter_map(|asset| self.matching_image(assets, asset))
            .filter_map(|asset| {
                let named_arch = asset_arch(&asset.name);
                named_arch
                    .is_none_or(|named| named == arch)
                    .then_some((named_arch.is_none(), asset))
            })
            // Prefer a named match to an unmarked asset, keeping release order on ties.
            .min_by_key(|(unmarked, _)| *unmarked)
            .map(|(_, asset)| asset)
    }

    fn matching_image<'a>(&self, assets: &'a [Asset], asset: &'a Asset) -> Option<&'a Asset> {
        if self.kind == AssetMatch::ReleaseFilename {
            return (asset.name == self.pattern).then_some(asset);
        }
        if self.kind == AssetMatch::Image {
            return (appimage_asset(&asset.name) && source::glob(self.pattern, &asset.name))
                .then_some(asset);
        }
        let name = asset.name.strip_suffix(".zsync")?;
        if !appimage_asset(name) || !source::glob(self.pattern, &asset.name) {
            return None;
        }
        assets.iter().find(|image| image.name == name)
    }
}
