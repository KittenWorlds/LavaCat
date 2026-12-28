//! Snapshot system fonts once in the trusted startup stage. Keep the
//! template's strong mappings alive as Parley prunes cloned local caches.
use parley::{FontContext, fontique::SourceKind};
use std::{collections::HashSet, sync::OnceLock};

const MAX_FILES: usize = 4096;
const MAX_BYTES: u64 = 512 * 1024 * 1024;
static SYSTEM: OnceLock<(FontContext, usize)> = OnceLock::new();

/// Prime system font sources before disabling file access (CSS Fonts §5.2).
/// Returns the number of available system files. Call only in a fresh service
/// with a clean environment, before creating any resolver or shaping text.
/// Each subsequent context still gets a private collection for web fonts.
pub fn preload_system_fonts() -> usize {
    SYSTEM.get_or_init(load).1
}

pub(super) fn template() -> Option<FontContext> {
    SYSTEM.get().map(|(context, _)| context.clone())
}

fn load() -> (FontContext, usize) {
    let mut context = FontContext::new();
    let names: Vec<_> = context
        .collection
        .family_names()
        .take(MAX_FILES)
        .map(str::to_owned)
        .collect();
    let mut remaining = MAX_BYTES;
    let mut files = HashSet::new();
    let mut count = 0;
    for name in names {
        let Some(family) = context.collection.family_by_name(&name) else {
            continue;
        };
        for font in family.fonts() {
            let source = font.source();
            if files.len() >= MAX_FILES || !files.insert(source.id()) {
                continue;
            }
            let SourceKind::Path(path) = source.kind() else {
                continue;
            };
            let Ok(path) = path.canonicalize() else {
                continue;
            };
            if !path.starts_with("/usr/share/fonts") && !path.starts_with("/usr/local/share/fonts")
            {
                continue;
            }
            let Ok(meta) = path.metadata() else { continue };
            if !meta.is_file() || meta.len() == 0 || meta.len() > remaining {
                continue;
            }
            if context.source_cache.get(source).is_some() {
                remaining -= meta.len();
                count += 1;
            }
        }
    }
    // Share the cache's weak references, never the mutable collection.
    context.source_cache.make_shared();
    (context, count)
}
