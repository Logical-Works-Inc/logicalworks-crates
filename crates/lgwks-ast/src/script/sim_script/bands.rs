//! The families as tests: one `#[test]` per band of each family, the
//! coverage checks over one band, and the replay and divergence checks over
//! every family at once.

use crate::script::lexicon::{Kind, LEXICON};

use super::labels::{LabelError, label_family};
use super::passthrough::{PassthroughError, passthrough_family};
use super::sim_plants::PlantBroke;
use super::{
    PLANTS, SCRIPT_BASE, SEEDS_PER_BAND, Script, expansion_family, misalignment_family,
    nested_plant_family, plant_family, planting, tree_family,
};

/// Why a band, a coverage check or a replay check failed.
#[derive(Debug)]
enum BandError {
    /// A family refused or broke a property; its message names the seed.
    Family(String),
    /// The step-label family failed.
    Label(LabelError),
    /// The passthrough family failed.
    Passthrough(PassthroughError),
    /// A planting family refused or broke a property.
    Plant(PlantBroke),
    /// Words of the lexicon no script in the band says.
    Unsaid(Vec<String>),
    /// Refusal lines the band never planted.
    Unplanted(Vec<String>),
    /// One seed range traced two different results.
    Replay { once: Vec<u64>, again: Vec<u64> },
    /// Families, by position, that traced two seed ranges identically.
    Identical(Vec<usize>),
}

impl std::fmt::Display for BandError {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match *self {
            Self::Family(ref message) => write!(out, "{message}"),
            Self::Label(ref error) => write!(out, "{error}"),
            Self::Passthrough(ref error) => write!(out, "{error}"),
            Self::Plant(ref broke) => write!(out, "{broke:?}"),
            Self::Unsaid(ref words) => write!(out, "no script in the band says {words:?}"),
            Self::Unplanted(ref lines) => write!(out, "the band never planted {lines:?}"),
            Self::Replay {
                ref once,
                ref again,
            } => {
                write!(out, "one seed range traced {once:x?} and then {again:x?}")
            }
            Self::Identical(ref families) => write!(
                out,
                "families {families:?} traced two seed ranges identically"
            ),
        }
    }
}

impl std::error::Error for BandError {}

impl From<LabelError> for BandError {
    fn from(error: LabelError) -> Self {
        Self::Label(error)
    }
}

impl From<PassthroughError> for BandError {
    fn from(error: PassthroughError) -> Self {
        Self::Passthrough(error)
    }
}

impl From<PlantBroke> for BandError {
    fn from(broke: PlantBroke) -> Self {
        Self::Plant(broke)
    }
}

impl From<String> for BandError {
    fn from(message: String) -> Self {
        Self::Family(message)
    }
}

/// One `#[test]` per band of a family, so a failing band names itself.
macro_rules! bands {
    ($family:ident: $($test:ident = $band:literal),+ $(,)?) => {
        $(
            #[test]
            fn $test() -> Result<(), BandError> {
                $family(SEEDS_PER_BAND.saturating_mul($band), SEEDS_PER_BAND)
                    .map(drop)
                    .map_err(BandError::from)
            }
        )+
    };
}

bands!(tree_family:
    sim_the_line_tree_matches_the_indentation_model_band_00 = 0,
    sim_the_line_tree_matches_the_indentation_model_band_01 = 1,
    sim_the_line_tree_matches_the_indentation_model_band_02 = 2,
    sim_the_line_tree_matches_the_indentation_model_band_03 = 3,
);

bands!(misalignment_family:
    sim_a_misaligned_line_is_refused_at_its_own_line_band_00 = 0,
    sim_a_misaligned_line_is_refused_at_its_own_line_band_01 = 1,
);

bands!(expansion_family:
    sim_every_generated_script_expands_band_00 = 0,
    sim_every_generated_script_expands_band_01 = 1,
);

bands!(plant_family:
    sim_a_planted_refusal_is_spanned_at_its_own_token_band_00 = 0,
    sim_a_planted_refusal_is_spanned_at_its_own_token_band_01 = 1,
    sim_a_planted_refusal_is_spanned_at_its_own_token_band_02 = 2,
    sim_a_planted_refusal_is_spanned_at_its_own_token_band_03 = 3,
);

bands!(nested_plant_family:
    sim_a_refusal_nested_in_brackets_is_still_refused_band_00 = 0,
    sim_a_refusal_nested_in_brackets_is_still_refused_band_01 = 1,
);

bands!(label_family:
    sim_step_labels_survive_a_line_inserted_above_band_00 = 0,
    sim_step_labels_survive_a_line_inserted_above_band_01 = 1,
);

bands!(passthrough_family:
    sim_the_map_lists_exactly_the_plain_rust_lines_band_00 = 0,
    sim_the_map_lists_exactly_the_plain_rust_lines_band_01 = 1,
);

#[test]
fn sim_one_band_of_scripts_says_every_word() -> Result<(), BandError> {
    let mut said: Vec<Kind> = Vec::new();
    for offset in 0..SEEDS_PER_BAND {
        let script = Script::drawn(SCRIPT_BASE.wrapping_add(offset))?;
        for kind in script.said {
            if !said.contains(&kind) {
                said.push(kind);
            }
        }
    }
    let unsaid: Vec<String> = LEXICON
        .iter()
        .filter(|row| !said.contains(&row.kind()))
        .map(|row| row.kind().spelling().to_owned())
        .collect();
    if unsaid.is_empty() {
        Ok(())
    } else {
        Err(BandError::Unsaid(unsaid))
    }
}

#[test]
fn sim_one_band_plants_every_refusal() -> Result<(), BandError> {
    let (_, drawn) = planting(0, SEEDS_PER_BAND, false)?;
    let missing: Vec<String> = PLANTS
        .iter()
        .enumerate()
        .filter(|&(index, _)| !drawn.contains(&index))
        .map(|(_, plant)| plant.line.to_owned())
        .collect();
    if missing.is_empty() {
        Ok(())
    } else {
        Err(BandError::Unplanted(missing))
    }
}

/// Every family, over `count` seeds from `first`, as one trace.
fn every_family(first: u64, count: u64) -> Result<Vec<u64>, BandError> {
    Ok(vec![
        tree_family(first, count)?,
        misalignment_family(first, count)?,
        expansion_family(first, count)?,
        plant_family(first, count)?,
        nested_plant_family(first, count)?,
        label_family(first, count)?,
        passthrough_family(first, count)?,
    ])
}

#[test]
fn sim_the_same_seed_replays_to_the_same_trace() -> Result<(), BandError> {
    let once = every_family(0, 64)?;
    let again = every_family(0, 64)?;
    if once == again {
        Ok(())
    } else {
        Err(BandError::Replay { once, again })
    }
}

#[test]
fn sim_distinct_seeds_diverge_in_every_family() -> Result<(), BandError> {
    let low = every_family(0, 64)?;
    let high = every_family(64, 64)?;
    let same: Vec<usize> = low
        .iter()
        .zip(&high)
        .enumerate()
        .filter(|&(_, (left, right))| left == right)
        .map(|(family, _)| family)
        .collect();
    if same.is_empty() {
        Ok(())
    } else {
        Err(BandError::Identical(same))
    }
}

#[test]
fn sim_four_thousand_seeds_hold_every_property() -> Result<(), BandError> {
    every_family(1_048_576, 4096).map(drop)
}
