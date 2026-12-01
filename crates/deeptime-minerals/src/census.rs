// SPDX-License-Identifier: MPL-2.0
//! Per-type deposit census of one accepted epoch: how many deposits of each kind formed,
//! survive, crop out or lie buried, and how the others ended (eroded, host removed,
//! subducted, consumed by children), with their contained primary commodity. Published as the
//! planet-wide `mineral.deposit_census` event every epoch, so a snapshot's log carries the
//! census history.

use crate::deposits::{DepositFate, DepositKind, MineralBody};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Kind of the census event.
pub const EVENT_DEPOSIT_CENSUS: &str = "mineral.deposit_census";

/// Census of one deposit kind (or of all kinds).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct KindCensus {
    /// Records born up to the census time.
    pub formed: u64,
    /// Records born in this epoch.
    pub formed_this_epoch: u64,
    pub alive: u64,
    /// Alive with the top of the body at the surface (records with a depth profile).
    pub exposed: u64,
    /// Alive with the top of the body below the surface (records with a depth profile).
    pub buried: u64,
    pub eroded: u64,
    pub host_removed: u64,
    pub subducted: u64,
    pub consumed: u64,
    /// Ended without a recorded fate (records written before fates existed).
    pub ended_unrecorded: u64,
    /// Records with a parent body (placers, supergene blankets, gossans over a parent).
    pub children: u64,
    /// Cells where the kind's mineral system was evaluated this epoch.
    pub permissive_cells: u64,
    /// Primary commodity formed and still in place (t).
    pub original_t: f64,
    pub remaining_t: f64,
    /// Mean mineral-system favourability of the alive records that carry a scorecard.
    pub mean_favourability: f64,
}

impl KindCensus {
    fn add(&mut self, other: &KindCensus) {
        self.formed += other.formed;
        self.formed_this_epoch += other.formed_this_epoch;
        self.alive += other.alive;
        self.exposed += other.exposed;
        self.buried += other.buried;
        self.eroded += other.eroded;
        self.host_removed += other.host_removed;
        self.subducted += other.subducted;
        self.consumed += other.consumed;
        self.ended_unrecorded += other.ended_unrecorded;
        self.children += other.children;
        self.permissive_cells += other.permissive_cells;
        self.original_t += other.original_t;
        self.remaining_t += other.remaining_t;
    }
}

/// The census of every deposit kind at one epoch.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DepositCensus {
    pub epoch: u64,
    pub sim_time_s: f64,
    /// Every kind, by its serialized name, including kinds with no record.
    pub kinds: BTreeMap<String, KindCensus>,
    pub totals: KindCensus,
}

/// Counts `deposits` at time `t1` for the epoch `(t0, t1]`. `permissive` holds the number of
/// cells each kind's system was evaluated on this epoch.
pub fn deposit_census(
    deposits: &[MineralBody],
    epoch: u64,
    t0: f64,
    t1: f64,
    permissive: &BTreeMap<DepositKind, u64>,
) -> DepositCensus {
    let mut kinds: BTreeMap<String, KindCensus> = DepositKind::ALL
        .iter()
        .map(|k| {
            (
                k.slug(),
                KindCensus {
                    permissive_cells: permissive.get(k).copied().unwrap_or(0),
                    ..KindCensus::default()
                },
            )
        })
        .collect();
    let mut favour: BTreeMap<String, (f64, u64)> = BTreeMap::new();
    for d in deposits.iter().filter(|d| d.header.birth_time_s <= t1) {
        let slug = d.deposit.kind.slug();
        let c = kinds.entry(slug.clone()).or_default();
        c.formed += 1;
        if d.header.birth_time_s > t0 {
            c.formed_this_epoch += 1;
        }
        if d.deposit.parent_deposit_id.is_some() {
            c.children += 1;
        }
        c.original_t += d.original_tonnage_kg() / 1_000.0;
        let alive = d.header.death_time_s.is_none_or(|t| t > t1);
        if alive {
            c.alive += 1;
            c.remaining_t += d.remaining_kg() / 1_000.0;
            if let Some(p) = &d.deposit.profile {
                if p.top_depth_m <= 0.0 {
                    c.exposed += 1;
                } else {
                    c.buried += 1;
                }
                let f = favour.entry(slug).or_insert((0.0, 0));
                f.0 += p.scores.favourability;
                f.1 += 1;
            }
        } else {
            match d.deposit.fate {
                Some(DepositFate::Eroded) => c.eroded += 1,
                Some(DepositFate::HostRemoved) => c.host_removed += 1,
                Some(DepositFate::Subducted) => c.subducted += 1,
                Some(DepositFate::Consumed) => c.consumed += 1,
                None => c.ended_unrecorded += 1,
            }
        }
    }
    for (slug, (sum, count)) in favour {
        if let Some(c) = kinds.get_mut(&slug) {
            c.mean_favourability = sum / count as f64;
        }
    }
    let mut totals = KindCensus::default();
    for c in kinds.values() {
        totals.add(c);
    }
    DepositCensus {
        epoch,
        sim_time_s: t1,
        kinds,
        totals,
    }
}
