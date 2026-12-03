use serde::{Deserialize, Serialize};

use crate::PlayerSlot;

/// Where a game is in its cycle. A game starts on Day 0 (a short discussion with no voting),
/// then alternates Night 1, Day 1, Night 2, Day 2, and so on.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum GamePhase {
    /// Players are in the lobby; no game is running.
    Lobby,
    Day {
        day: u32,
        stage: DayStage,
    },
    Night {
        night: u32,
        stage: NightStage,
    },
    GameOver,
}

/// The parts of a day. Every day after a night opens with Morning, while clients show what the
/// night did (a funeral for each death), then Discussion leads to Voting. When enough votes land
/// on one player they go on trial: Defense, then Judgement. A guilty verdict leads to LastWords
/// and then Execution, which ends the day. Otherwise voting resumes, up to
/// [`crate::TRIALS_PER_DAY`] trials.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DayStage {
    /// The start of a day after a night: the night's deaths have been announced, and clients
    /// hold a funeral for each one. Its length grows with the number of deaths.
    Morning,
    Discussion,
    Voting {
        trials_left: u8,
    },
    Defense {
        accused: PlayerSlot,
    },
    Judgement {
        accused: PlayerSlot,
    },
    LastWords {
        accused: PlayerSlot,
    },
    /// The convicted player is executed; their death was announced as this began, and clients
    /// show the execution and then their funeral. Night follows.
    Execution {
        accused: PlayerSlot,
    },
}

/// The parts of a night, always in this order and always the same length, so their timing gives
/// nothing away. Players pick their actions while Choosing. In each minigame stage every living
/// player plays one minigame: a fight for an attacker and their victim, a skill check for
/// everyone else, each moving their pie (see [`crate::PIE_START`]). The night ends with the
/// Spin, when every pie is spun.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum NightStage {
    Choosing,
    /// The first minigame stage. Everyone plays a skill check.
    Roleblock,
    /// The other minigame stages, [`crate::ACTION_ROUNDS`] of them (from 1). Fights go in the
    /// first round both fighters are free (a second attack on the same victim goes in a later
    /// one); everyone else plays a skill check.
    Actions {
        round: u8,
    },
    /// Every living player's pie is spun, and each is told how theirs landed. The night's
    /// actions resolve at its end, at dawn.
    Spin,
}

impl NightStage {
    /// The stage after this one, or None after the last.
    pub fn next(self) -> Option<NightStage> {
        Some(match self {
            NightStage::Choosing => NightStage::Roleblock,
            NightStage::Roleblock => NightStage::Actions { round: 1 },
            NightStage::Actions { round } if round < crate::ACTION_ROUNDS => {
                NightStage::Actions { round: round + 1 }
            }
            NightStage::Actions { .. } => NightStage::Spin,
            NightStage::Spin => return None,
        })
    }
}

impl GamePhase {
    pub fn is_night(&self) -> bool {
        matches!(self, GamePhase::Night { .. })
    }

    /// Whether night actions can still be picked or changed.
    pub fn is_choosing(&self) -> bool {
        matches!(
            self,
            GamePhase::Night {
                stage: NightStage::Choosing,
                ..
            }
        )
    }

    pub fn is_day(&self) -> bool {
        matches!(self, GamePhase::Day { .. })
    }

    /// The player on trial, during the trial stages of a day.
    pub fn accused(&self) -> Option<PlayerSlot> {
        match self {
            GamePhase::Day {
                stage:
                    DayStage::Defense { accused }
                    | DayStage::Judgement { accused }
                    | DayStage::LastWords { accused },
                ..
            } => Some(*accused),
            _ => None,
        }
    }
}
