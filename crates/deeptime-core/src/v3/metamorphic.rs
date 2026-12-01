// SPDX-License-Identifier: MPL-2.0
//! Metamorphic products: maps the `(P, T)` assemblage computed for a stratum onto a rock class
//! of the run's own material catalog, so metamorphosed strata carry metamorphic rock ids.
//!
//! The mapping reads only catalog data (`rocks.json` `metamorphic_path`, the ordered grades a
//! protolith passes through) and the class names of `MetamorphicRock`:
//!
//! 1. An unmetamorphosed assemblage (`MetamorphicRock::Protolith`) keeps the protolith.
//! 2. A protolith whose catalog entry lists no `metamorphic_path` (coal, evaporites, iron
//!    formation, rocks that are already metamorphic) keeps its class: the catalog names no
//!    product for it.
//! 3. The assemblage's own class (`slate`, `schist`, `marble`, ...) is used when the catalog
//!    has it and it lies on the protolith's path (or on the path of a step of that path), or
//!    when it is a facies-specific rock the classification only produces for the right
//!    protolith (`blueschist`, `eclogite`, `hornfels`, `skarn`).
//! 4. Otherwise the protolith's own path decides: high-grade assemblages (schist, gneiss,
//!    amphibolite, granulite, migmatite) take its last step, low-grade ones its first. This is
//!    how a quartz sandstone that the coarse protolith table calls pelitic becomes quartzite,
//!    a granite becomes gneiss, a gypsum becomes anhydrite and a peridotite serpentinite.

use deeptime_model::{DeepTimeResult, MaterialCatalog, MaterialId};
use deeptime_physics::structure::MetamorphicRock;
use std::collections::BTreeSet;

/// Rocks the facies classification only produces for the protolith that can form them.
const FACIES_SPECIFIC: [&str; 4] = ["blueschist", "eclogite", "hornfels", "skarn"];

/// Catalog class name of an assemblage, `None` where the catalog convention has no class of its
/// own (granulite, migmatite, metaperidotite, spotted slate) or nothing changed (protolith).
fn class_name(rock: MetamorphicRock) -> Option<&'static str> {
    use MetamorphicRock as R;
    match rock {
        R::Protolith | R::Granulite | R::Migmatite | R::Metaperidotite | R::SpottedSlate => None,
        R::Slate => Some("slate"),
        R::Phyllite => Some("phyllite"),
        R::Schist => Some("schist"),
        R::Gneiss => Some("gneiss"),
        R::Quartzite => Some("quartzite"),
        R::Marble => Some("marble"),
        R::Skarn => Some("skarn"),
        R::Greenstone => Some("greenstone"),
        R::Amphibolite => Some("amphibolite"),
        R::Blueschist => Some("blueschist"),
        R::Eclogite => Some("eclogite"),
        R::Hornfels => Some("hornfels"),
    }
}

fn high_grade(rock: MetamorphicRock) -> bool {
    use MetamorphicRock as R;
    matches!(
        rock,
        R::Schist | R::Gneiss | R::Amphibolite | R::Granulite | R::Migmatite | R::Eclogite
    )
}

/// Every catalog key reachable along `metamorphic_path` from `protolith`.
fn path_closure(cat: &MaterialCatalog, protolith: MaterialId) -> DeepTimeResult<BTreeSet<String>> {
    let mut seen = BTreeSet::new();
    let mut stack: Vec<String> = cat.get(protolith)?.metamorphic_path.clone();
    while let Some(k) = stack.pop() {
        if seen.insert(k.clone()) {
            stack.extend(cat.get(cat.resolve(&k)?)?.metamorphic_path.iter().cloned());
        }
    }
    Ok(seen)
}

/// Catalog material of `protolith` metamorphosed to the assemblage `rock` (see module docs).
pub fn metamorphic_product(
    cat: &MaterialCatalog,
    protolith: MaterialId,
    rock: MetamorphicRock,
) -> DeepTimeResult<MaterialId> {
    if rock == MetamorphicRock::Protolith {
        return Ok(protolith);
    }
    let path = &cat.get(protolith)?.metamorphic_path;
    let (Some(first), Some(last)) = (path.first(), path.last()) else {
        return Ok(protolith);
    };
    if let Some(name) = class_name(rock)
        && let Ok(id) = cat.resolve(name)
    {
        let key = &cat.get(id)?.key;
        if FACIES_SPECIFIC.contains(&name) || path_closure(cat, protolith)?.contains(key) {
            return Ok(id);
        }
    }
    cat.resolve(if high_grade(rock) { last } else { first })
}

#[cfg(test)]
mod tests {
    use super::*;
    use MetamorphicRock as R;

    fn key(cat: &MaterialCatalog, id: MaterialId) -> String {
        cat.get(id).unwrap().key.clone()
    }

    #[test]
    fn protoliths_follow_their_catalog_paths() {
        let cat = MaterialCatalog::earthlike_default().unwrap();
        let m = |name: &str, rock| {
            key(
                &cat,
                metamorphic_product(&cat, cat.resolve(name).unwrap(), rock).unwrap(),
            )
        };
        assert_eq!(m("shale", R::Slate), "deeptime:slate");
        assert_eq!(m("shale", R::Phyllite), "deeptime:phyllite");
        assert_eq!(m("shale", R::Schist), "deeptime:schist");
        assert_eq!(m("shale", R::Gneiss), "deeptime:gneiss");
        assert_eq!(m("shale", R::Migmatite), "deeptime:gneiss");
        assert_eq!(m("limestone", R::Marble), "deeptime:marble");
        assert_eq!(m("sandstone", R::Slate), "deeptime:quartzite");
        assert_eq!(m("sandstone", R::Quartzite), "deeptime:quartzite");
        assert_eq!(m("basalt", R::Greenstone), "deeptime:greenstone");
        assert_eq!(m("basalt", R::Amphibolite), "deeptime:amphibolite");
        assert_eq!(m("basalt", R::Blueschist), "deeptime:blueschist");
        assert_eq!(m("basalt", R::Eclogite), "deeptime:eclogite");
        assert_eq!(m("basalt", R::Granulite), "deeptime:amphibolite");
        assert_eq!(m("peridotite", R::Metaperidotite), "deeptime:serpentinite");
        assert_eq!(m("granite", R::Quartzite), "deeptime:gneiss");
        assert_eq!(m("gypsum", R::Slate), "deeptime:anhydrite");
        // No catalog path: the class is kept.
        assert_eq!(m("coal", R::Slate), "deeptime:coal");
        assert_eq!(m("gneiss", R::Migmatite), "deeptime:gneiss");
        assert_eq!(m("shale", R::Protolith), "deeptime:shale");
    }
}
