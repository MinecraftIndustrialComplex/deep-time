# Third-party notices

Deep Time V2 is licensed under the Mozilla Public License 2.0 (`LICENSE`).
V1 history is preserved on branch `v1-archive` and tag `v1.0-archive`.

## Ported code

| Source | License | Used for | Deep Time files |
|---|---|---|---|
| [Noddy](https://github.com/Loop3D/noddyverse) (Jessell & Valenta 1996; Jessell et al. 2022, Earth Syst. Sci. Data 14:381-392), commit `6a21b2374516f8506c19cabcbe3ead00be9cc45d` | MIT, Copyright (c) 2021 Loop3D (original code by Mark Jessell; `matrix.c` (c) Ewen Christopher & Monash University 1994) | Inverse-kinematic 3D structural geology (folds, faults, shear zones, unconformities, dykes, plugs, tilts, strain) and stratigraphy evaluation | `crates/deeptime-noddy/src/*.rs`, `crates/deeptime-noddy/tests/data/reference.txt` |

## Public-domain scientific data

- **U.S. Geological Survey grade-tonnage models and reports** (public domain, works of the U.S.
  Government): OFR 2008-1155 (porphyry copper), OFR 2009-1252 (sediment-hosted Zn-Pb), Bulletin
  1693 models 31a, 32a/b, 34a, and 39a, SIR 2010-5070-A/-B/-N, Circular 891 (coal), OFR 95-831,
  PP 1625-A, PP 1698, OFR 88-450-G, OFR 94-220, OFR 2003-253, DDS-60, and DDS-69-B. Stored in
  `data/earthlike/usgs/*.json` and referenced by `data/earthlike/deposits.json`.

## Scientific literature (algorithms and equations, not redistributed code)

Deep Time V2 implements standard published continuum equations from scratch on a cubed-sphere
finite-volume grid:

- **Mantle thermal evolution & tectonic regimes:** Stevenson et al. (1983), Korenaga (2008),
  Nimmo (2015), Moresi & Solomatov (1998), Foley & Driscoll (2016).
- **Thin-shell viscoplastic lithosphere:** England & McKenzie (1982), Houseman & England (1986),
  Bird (1999, `SHELLS`), Byerlee (1978).
- **Fluvial, hillslope, glacial, and marine surface processes:** Braun & Willett (2013, FastScape),
  Yuan et al. (2019), Barnes et al. (2014, Priority-Flood), Roering et al. (1999), Burov & Diament
  (1995), Collins et al. (2005).
- **Generalized planetary climate & volatile phase states:** North & Coakley (1979), Held & Hou
  (1980), Kaspi & Showman (2015), Smith & Barstad (2004), Walker et al. (1981), Kopparapu et al.
  (2013).
- **Mineral systems:** McCuaig et al. (2010), Skirrow et al. (2019), Waples (1980).
