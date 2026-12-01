// SPDX-License-Identifier: MPL-2.0
//! `--spec-json <path-or-inline-json>` of `v3 run`: one JSON object holding any of the recipe
//! flags (`preset`, `seed`, `face_res`, `duration_myr`, `dt_myr`, `finisher_steps`, `threads`)
//! plus every key of `deeptime_studio::v3::api::SpecOverrides` (all 14 `PlanetSpec` physics
//! values, the body and orbit values, and the recipe extensions; `GET /api/v3/editor` and
//! `deeptime_studio::v3::spec::PARAMS` document them). Unknown keys are an error. A key given
//! both as a flag and in the document must agree. The value is read as inline JSON when it
//! starts with `{`, otherwise as a file path.

use super::coupled::RecipeFlags;
use super::{CliError, CliResult};
use deeptime_core::v3::PresetKind;
use deeptime_studio::v3::api::SpecOverrides;
use deeptime_studio::v3::spec;
use serde_json::{Map, Value};
use std::fmt::Display;
use std::fs;

/// A parsed `--spec-json` document.
#[derive(Clone, Debug, Default)]
pub struct SpecDoc {
    pub preset: Option<String>,
    pub seed: Option<u64>,
    pub face_res: Option<u32>,
    pub duration_myr: Option<f64>,
    pub dt_myr: Option<f64>,
    pub finisher_steps: Option<usize>,
    pub threads: Option<usize>,
    pub overrides: SpecOverrides,
}

impl SpecDoc {
    pub fn load(arg: &str) -> CliResult<Self> {
        let text = if arg.trim_start().starts_with('{') {
            arg.to_string()
        } else {
            fs::read_to_string(arg)
                .map_err(|e| CliError::new(format!("cannot read --spec-json {arg}: {e}")))?
        };
        let v: Value = serde_json::from_str(&text)
            .map_err(|e| CliError::new(format!("--spec-json is not valid JSON: {e}")))?;
        let Value::Object(mut obj) = v else {
            return Err(CliError::new("--spec-json must be a JSON object"));
        };
        let mut take = |k: &str| obj.remove(k).filter(|v| !v.is_null());
        let int = |k: &str, v: Option<Value>| -> CliResult<Option<u64>> {
            v.map(|v| {
                v.as_u64().ok_or_else(|| {
                    CliError::new(format!("--spec-json {k} must be an unsigned integer"))
                })
            })
            .transpose()
        };
        let num = |k: &str, v: Option<Value>| -> CliResult<Option<f64>> {
            v.map(|v| {
                v.as_f64()
                    .ok_or_else(|| CliError::new(format!("--spec-json {k} must be a number")))
            })
            .transpose()
        };
        let narrow = |k: &str, v: Option<u64>| -> CliResult<Option<u32>> {
            v.map(|x| {
                u32::try_from(x).map_err(|_| CliError::new(format!("--spec-json {k} exceeds u32")))
            })
            .transpose()
        };
        let wide = |k: &str, v: Option<u64>| -> CliResult<Option<usize>> {
            v.map(|x| {
                usize::try_from(x)
                    .map_err(|_| CliError::new(format!("--spec-json {k} exceeds usize")))
            })
            .transpose()
        };
        let preset = take("preset")
            .map(|v| {
                v.as_str()
                    .map(str::to_string)
                    .ok_or_else(|| CliError::new("--spec-json preset must be a string"))
            })
            .transpose()?;
        let seed = int("seed", take("seed"))?;
        let face_res = narrow("face_res", int("face_res", take("face_res"))?)?;
        let duration_myr = num("duration_myr", take("duration_myr"))?;
        let dt_myr = num("dt_myr", take("dt_myr"))?;
        let finisher_steps = wide(
            "finisher_steps",
            int("finisher_steps", take("finisher_steps"))?,
        )?;
        let threads = wide("threads", int("threads", take("threads"))?)?;
        let rest: Map<String, Value> = obj;
        let overrides = spec::from_entries(rest).map_err(|e| {
            CliError::new(format!(
                "--spec-json: {e} (recipe keys: preset, seed, face_res, duration_myr, dt_myr, \
                 finisher_steps, threads)"
            ))
        })?;
        spec::validate_overrides(&overrides)?;
        Ok(Self {
            preset,
            seed,
            face_res,
            duration_myr,
            dt_myr,
            finisher_steps,
            threads,
            overrides,
        })
    }

    /// Merges the document's recipe keys into the flags; a key given both ways must agree.
    pub fn merge_into(
        &self,
        flags: &mut RecipeFlags,
        preset: &mut Option<PresetKind>,
        threads: &mut Option<usize>,
    ) -> CliResult<()> {
        fn pick<T: PartialEq + Copy + Display>(
            name: &str,
            flag: &mut Option<T>,
            doc: Option<T>,
        ) -> CliResult<()> {
            match (*flag, doc) {
                (Some(a), Some(b)) if a != b => Err(CliError::new(format!(
                    "--{} {a} disagrees with --spec-json {} {b}",
                    name.replace('_', "-"),
                    name
                ))),
                (None, Some(b)) => {
                    *flag = Some(b);
                    Ok(())
                }
                _ => Ok(()),
            }
        }
        if let Some(name) = &self.preset {
            let p = PresetKind::from_name(name)?;
            match preset {
                Some(q) if *q != p => {
                    return Err(CliError::new(format!(
                        "--preset {} disagrees with --spec-json preset {}",
                        q.name(),
                        p.name()
                    )));
                }
                _ => *preset = Some(p),
            }
        }
        pick("seed", &mut flags.seed, self.seed)?;
        pick("face_res", &mut flags.face_res, self.face_res)?;
        pick("duration_myr", &mut flags.duration_myr, self.duration_myr)?;
        pick("dt_myr", &mut flags.dt_myr, self.dt_myr)?;
        pick(
            "finisher_steps",
            &mut flags.finisher_steps,
            self.finisher_steps,
        )?;
        pick("threads", threads, self.threads)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_inline_documents_and_rejects_typos_and_conflicts() {
        let d = SpecDoc::load(
            r#"{"preset":"marslike","seed":9,"face_res":8,"gravity_m_s2":4.1,"co2_ppm":null}"#,
        )
        .unwrap();
        assert_eq!(d.preset.as_deref(), Some("marslike"));
        assert_eq!((d.seed, d.face_res), (Some(9), Some(8)));
        assert_eq!(d.overrides.gravity_m_s2, Some(4.1));
        assert_eq!(spec::entries(&d.overrides).unwrap().len(), 1);

        let mut flags = RecipeFlags {
            seed: Some(9),
            ..RecipeFlags::default()
        };
        let mut preset = None;
        let mut threads = Some(2);
        d.merge_into(&mut flags, &mut preset, &mut threads).unwrap();
        assert_eq!(preset, Some(PresetKind::Marslike));
        assert_eq!(flags.face_res, Some(8));
        assert_eq!(threads, Some(2));

        let mut clash = RecipeFlags {
            seed: Some(1),
            ..RecipeFlags::default()
        };
        let err = d
            .merge_into(&mut clash, &mut None, &mut None)
            .unwrap_err()
            .to_string();
        assert!(err.contains("--seed 1 disagrees"), "{err}");

        for bad in [
            r#"{"gravity":9.8}"#,
            r#"{"radius_m":-1}"#,
            r#"{"eccentricity":0.95}"#,
            r#"{"seed":-3}"#,
            r#"[1,2]"#,
        ] {
            assert!(SpecDoc::load(bad).is_err(), "{bad}");
        }
    }
}
