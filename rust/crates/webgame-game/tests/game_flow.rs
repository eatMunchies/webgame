//! Days, trials, chat visibility, and whole games, driven through `Game` with fake time.

use rand::seq::IndexedRandom;
use rand::{RngExt, SeedableRng};
use rand_chacha::ChaCha8Rng;
use webgame_game::{Audience, Game, Input, Outgoing, Seat, Timers};
use webgame_protocol::{
    ACTION_ROUNDS, ChatChannel, ChatSender, DayStage, DeathCause, ErrorCode, FIGHT_HP, FightMove,
    GameAction, GamePhase, MAX_CHANCE, Minigame, MinigamePlay, MinigameResult, NightAction,
    NightStage, Notice, Outcome, PIE_START, PIE_STEP, PlayerSlot, Role, STRIKE_WINDUP_MS,
    ServerMessage, UserId, Verdict,
};

/// Every phase lasts one second, except action rounds, which leave time for a knockout.
const PHASE: u64 = 1_000;
const ACTION_ROUND: u64 = 8_000;
const FUNERAL: u64 = 2_000;

fn timers() -> Timers {
    Timers {
        action_round: ACTION_ROUND,
        funeral: FUNERAL,
        ..Timers::uniform(PHASE)
    }
}

fn night(night: u32, stage: NightStage) -> GamePhase {
    GamePhase::Night { night, stage }
}

const STRIKE: GameAction = GameAction::Minigame(MinigamePlay::Move(FightMove::Strike));

fn check(chance: u8, done: bool) -> GameAction {
    GameAction::Minigame(MinigamePlay::Check { chance, done })
}

fn seats(count: usize) -> Vec<Seat> {
    (0..count)
        .map(|i| Seat {
            slot: PlayerSlot(i as u8),
            user_id: UserId(i as u64),
            name: format!("P{}", i + 1),
        })
        .collect()
}

fn slot(n: u8) -> PlayerSlot {
    PlayerSlot(n)
}

/// A game with fixed roles, and a clock to drive it.
struct Table {
    game: Game,
    now: u64,
    log: Vec<Outgoing>,
}

impl Table {
    fn new(roles: &[Role]) -> Self {
        Table::seeded(roles, 1)
    }

    fn seeded(roles: &[Role], seed: u64) -> Self {
        let (mut game, log) =
            Game::with_roles(seats(roles.len()), roles, seed, timers(), 0).unwrap();
        // Every pie lands in its chance, so a night goes the way its minigames went; tests of
        // the spin itself say otherwise.
        game.fix_spins(Some(true));
        Table { game, now: 0, log }
    }

    fn act(&mut self, from: u8, action: GameAction) {
        let out = self
            .game
            .handle(slot(from), Input::Action(action), self.now)
            .unwrap();
        self.log.extend(out);
    }

    fn try_act(&mut self, from: u8, action: GameAction) -> Result<(), ErrorCode> {
        let out = self
            .game
            .handle(slot(from), Input::Action(action), self.now)
            .map_err(|e| e.code)?;
        self.log.extend(out);
        Ok(())
    }

    fn say(&mut self, from: u8, channel: ChatChannel, text: &str) -> Result<(), ErrorCode> {
        let out = self
            .game
            .handle(
                slot(from),
                Input::Chat {
                    channel,
                    text: text.into(),
                },
                self.now,
            )
            .map_err(|e| e.code)?;
        self.log.extend(out);
        Ok(())
    }

    /// Runs the clock to the end of the current phase. A fight round with a fight still going
    /// runs on past its deadline, so this keeps going until the phase changes.
    fn next_phase(&mut self) {
        let phase = self.game.phase().clone();
        while *self.game.phase() == phase {
            self.now = self.game.deadline().expect("game is running");
            let out = self.game.tick(self.now);
            self.log.extend(out);
        }
    }

    /// Runs the clock until the phase matches.
    fn until(&mut self, wanted: impl Fn(&GamePhase) -> bool) {
        for _ in 0..50 {
            if wanted(self.game.phase()) {
                return;
            }
            self.next_phase();
        }
        panic!("never reached the phase; stuck at {:?}", self.game.phase());
    }

    fn until_voting(&mut self) {
        self.until(|p| {
            matches!(
                p,
                GamePhase::Day {
                    stage: DayStage::Voting { .. },
                    ..
                }
            )
        });
    }

    fn until_night(&mut self) {
        self.until(|p| p.is_night());
    }

    /// Runs the clock to the next day, or the end of the game.
    fn until_dawn(&mut self) {
        self.until(|p| !p.is_night());
    }

    /// Runs the clock to the next stage of the night, and returns the minigames it gave out.
    fn next_stage(&mut self) -> Vec<(u8, Minigame)> {
        let start = self.log.len();
        self.next_phase();
        self.log[start..]
            .iter()
            .filter_map(|o| match (&o.to, &o.message) {
                (Audience::One(to), ServerMessage::Minigame { game, .. }) => Some((to.0, *game)),
                _ => None,
            })
            .collect()
    }

    /// Plays out the rest of the night with every skill check passed and every attacker
    /// knocking out their victim, then runs to dawn.
    fn succeed_tonight(&mut self) {
        while self.game.phase().is_night() {
            let given = self.next_stage();
            let attackers: Vec<u8> = given
                .iter()
                .filter(|(_, game)| *game == Minigame::Fight { attacking: true })
                .map(|(n, _)| *n)
                .collect();
            for (n, game) in &given {
                if *game == Minigame::SkillCheck {
                    self.act(*n, check(MAX_CHANCE, true));
                }
            }
            for _ in 0..if attackers.is_empty() { 0 } else { FIGHT_HP } {
                for attacker in &attackers {
                    self.act(*attacker, STRIKE);
                }
                self.now += u64::from(STRIKE_WINDUP_MS);
                let out = self.game.tick(self.now);
                self.log.extend(out);
            }
        }
    }

    /// Messages seen by one player since the log was last cleared.
    fn seen_by(&self, n: u8) -> Vec<&ServerMessage> {
        self.log
            .iter()
            .filter(|o| o.to.includes(slot(n)))
            .map(|o| &o.message)
            .collect()
    }

    fn put_on_trial(&mut self, accused: u8, voters: &[u8]) {
        for voter in voters {
            self.act(*voter, GameAction::Vote(Some(slot(accused))));
        }
        assert_eq!(self.game.phase().accused(), Some(slot(accused)));
    }
}

#[test]
fn phases_go_day_zero_then_night_one_then_day_one() {
    let mut table = Table::new(&[Role::Mafioso, Role::Sheriff, Role::Doctor, Role::Jester]);
    assert_eq!(
        table.game.phase(),
        &GamePhase::Day {
            day: 0,
            stage: DayStage::Discussion
        }
    );
    assert_eq!(table.game.deadline(), Some(PHASE));
    table.next_phase();
    assert_eq!(table.game.phase(), &night(1, NightStage::Choosing));
    let mut stages = vec![NightStage::Roleblock];
    stages.extend((1..=ACTION_ROUNDS).map(|round| NightStage::Actions { round }));
    stages.push(NightStage::Spin);
    for stage in stages {
        table.next_phase();
        assert_eq!(table.game.phase(), &night(1, stage));
    }
    table.next_phase();
    assert_eq!(
        table.game.phase(),
        &GamePhase::Day {
            day: 1,
            stage: DayStage::Morning
        }
    );
    table.next_phase();
    assert_eq!(
        table.game.phase(),
        &GamePhase::Day {
            day: 1,
            stage: DayStage::Discussion
        }
    );
    table.next_phase();
    assert_eq!(
        table.game.phase(),
        &GamePhase::Day {
            day: 1,
            stage: DayStage::Voting { trials_left: 3 }
        }
    );
    table.next_phase();
    assert_eq!(table.game.phase(), &night(2, NightStage::Choosing));
}

#[test]
fn each_player_learns_only_their_own_role() {
    let table = Table::new(&[Role::Mafioso, Role::Sheriff, Role::Godfather, Role::Jester]);
    for (n, role) in [(0, Role::Mafioso), (1, Role::Sheriff)] {
        let starts: Vec<_> = table
            .seen_by(n)
            .into_iter()
            .filter_map(|m| match m {
                ServerMessage::GameStarted(start) => Some(start.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(starts.len(), 1);
        assert_eq!(starts[0].role, role);
        // Only the Mafia see the team.
        assert_eq!(starts[0].team.len(), if n == 0 { 2 } else { 0 });
    }
}

#[test]
fn a_failed_trial_returns_to_voting_and_three_end_the_day() {
    let mut table = Table::new(&[
        Role::Mafioso,
        Role::Sheriff,
        Role::Doctor,
        Role::Lookout,
        Role::Jester,
    ]);
    table.until_voting();
    for trial in 0..3u8 {
        // Three of five votes is a majority.
        table.put_on_trial(4, &[0, 1, 2]);
        table.next_phase(); // defense -> judgement
        table.act(0, GameAction::Judgement(Verdict::Innocent));
        table.next_phase(); // judgement -> verdict
        if trial < 2 {
            assert_eq!(
                table.game.phase(),
                &GamePhase::Day {
                    day: 1,
                    stage: DayStage::Voting {
                        trials_left: 2 - trial
                    }
                }
            );
        }
    }
    assert_eq!(table.game.phase(), &night(2, NightStage::Choosing));
}

#[test]
fn voting_resumes_with_the_time_it_had_left() {
    let mut table = Table::new(&[Role::Mafioso, Role::Sheriff, Role::Doctor, Role::Lookout]);
    table.until_voting();
    table.now += 400;
    table.put_on_trial(0, &[1, 2, 3]);
    table.next_phase();
    table.next_phase(); // nobody judged: not guilty
    // 400 ms of voting were used before the trial, so 600 ms are left after it.
    assert_eq!(table.game.deadline(), Some(table.now + PHASE - 400));
}

#[test]
fn a_guilty_verdict_lynches_reveals_the_will_and_ends_the_day() {
    let mut table = Table::new(&[
        Role::Mafioso,
        Role::Sheriff,
        Role::Doctor,
        Role::Lookout,
        Role::Survivor,
    ]);
    table.act(0, GameAction::SetLastWill("I was framed".into()));
    table.until_voting();
    table.put_on_trial(0, &[1, 2, 3]);
    assert!(
        table.say(1, ChatChannel::General, "hi").is_err(),
        "only the accused speaks in defense"
    );
    table.say(0, ChatChannel::General, "it wasn't me").unwrap();
    table.next_phase();
    for voter in [1, 2, 3] {
        table.act(voter, GameAction::Judgement(Verdict::Guilty));
    }
    assert_eq!(
        table.try_act(0, GameAction::Judgement(Verdict::Innocent)),
        Err(ErrorCode::NotAllowedNow)
    );
    table.log.clear();
    table.next_phase();
    assert!(matches!(
        table.game.phase(),
        GamePhase::Day {
            stage: DayStage::LastWords { .. },
            ..
        }
    ));
    assert!(table.log.iter().any(|o| matches!(
        o.message,
        ServerMessage::TrialResult {
            guilty: 3,
            convicted: true,
            ..
        }
    )));
    table.next_phase();
    let deaths = table.log.iter().find_map(|o| match &o.message {
        ServerMessage::Deaths(deaths) if !deaths.is_empty() => Some(deaths.clone()),
        _ => None,
    });
    let deaths = deaths.expect("a death report");
    assert_eq!(deaths[0].role, Role::Mafioso);
    assert_eq!(deaths[0].will, "I was framed");
    assert_eq!(deaths[0].causes, vec![DeathCause::Lynched]);
    // The execution plays out before the game ends.
    assert!(matches!(
        table.game.phase(),
        GamePhase::Day {
            stage: DayStage::Execution { accused },
            ..
        } if *accused == slot(0)
    ));
    assert!(table.game.result().is_none());
    table.next_phase();
    // The only Mafia member is gone, so the Town (and the Survivor) win.
    let result = table.game.result().expect("game over");
    assert_eq!(result.outcome, Outcome::Town);
    assert!(result.winners.contains(&slot(4)));
    assert!(!result.winners.contains(&slot(0)));
}

#[test]
fn a_morning_holds_a_funeral_for_each_death_in_silence() {
    let mut table = Table::new(&[
        Role::Mafioso,
        Role::Sheriff,
        Role::Lookout,
        Role::Investigator,
        Role::Tracker,
    ]);
    table.until_night();
    table.act(0, GameAction::Night(Some(NightAction::Target(slot(1)))));
    table.succeed_tonight();
    assert!(!table.game.player(slot(1)).unwrap().alive);
    assert_eq!(
        table.game.phase(),
        &GamePhase::Day {
            day: 1,
            stage: DayStage::Morning
        }
    );
    // The bare morning, and one funeral.
    assert_eq!(table.game.deadline(), Some(table.now + PHASE + FUNERAL));
    assert_eq!(
        table.say(2, ChatChannel::General, "who did it"),
        Err(ErrorCode::NotAllowedNow)
    );
    table.next_phase();
    assert_eq!(
        table.game.phase(),
        &GamePhase::Day {
            day: 1,
            stage: DayStage::Discussion
        }
    );
    table.say(2, ChatChannel::General, "who did it").unwrap();
}

#[test]
fn a_lynched_jester_wins_and_haunts_a_guilty_voter() {
    let mut table = Table::new(&[
        Role::Mafioso,
        Role::Sheriff,
        Role::Doctor,
        Role::Lookout,
        Role::Jester,
        Role::Investigator,
    ]);
    table.until_voting();
    table.put_on_trial(4, &[1, 2, 3, 5]);
    table.next_phase();
    table.act(1, GameAction::Judgement(Verdict::Guilty));
    table.act(2, GameAction::Judgement(Verdict::Innocent));
    table.act(3, GameAction::Judgement(Verdict::Guilty));
    table.act(5, GameAction::Judgement(Verdict::Guilty));
    table.next_phase(); // -> last words
    table.log.clear();
    table.next_phase(); // -> lynch, execution
    table.next_phase(); // -> night 2
    assert_eq!(table.game.phase(), &night(2, NightStage::Choosing));
    assert!(table.game.player(slot(4)).unwrap().won);
    assert!(
        table
            .seen_by(4)
            .contains(&&ServerMessage::Notices(vec![Notice::ChooseHaunt {
                candidates: vec![slot(1), slot(3), slot(5)],
            }]))
    );
    // Only guilty voters can be haunted.
    assert_eq!(
        table.try_act(4, GameAction::Night(Some(NightAction::Target(slot(2))))),
        Err(ErrorCode::InvalidTarget)
    );
    table.act(4, GameAction::Night(Some(NightAction::Target(slot(3)))));
    table.succeed_tonight();
    assert!(!table.game.player(slot(3)).unwrap().alive);
}

#[test]
fn executioner_wins_on_a_lynch_and_turns_jester_on_a_night_death() {
    // Executioners target the first Town member: seat 1, the Sheriff.
    let roles = [
        Role::Mafioso,
        Role::Sheriff,
        Role::Doctor,
        Role::Lookout,
        Role::Executioner,
    ];
    let mut table = Table::new(&roles);
    table.until_voting();
    table.put_on_trial(1, &[0, 2, 3]);
    table.next_phase();
    for voter in [0, 2, 3, 4] {
        table.act(voter, GameAction::Judgement(Verdict::Guilty));
    }
    table.next_phase();
    table.next_phase();
    assert!(table.game.player(slot(4)).unwrap().won);

    let mut table = Table::new(&roles);
    table.until_night();
    table.act(0, GameAction::Night(Some(NightAction::Target(slot(1)))));
    table.log.clear();
    table.succeed_tonight();
    assert_eq!(table.game.player(slot(4)).unwrap().role, Role::Jester);
    assert!(
        table
            .seen_by(4)
            .contains(&&ServerMessage::RoleChanged { role: Role::Jester })
    );
}

#[test]
fn chat_reaches_only_those_who_may_read_it() {
    let mut table = Table::new(&[
        Role::Mafioso,
        Role::Godfather,
        Role::Doctor,
        Role::Medium,
        Role::Sheriff,
        Role::Lookout,
        Role::Investigator,
    ]);
    table.log.clear();

    // A whisper: everyone sees that it happened, only the two see the text.
    table
        .say(2, ChatChannel::Whisper { to: slot(4) }, "I'm the doctor")
        .unwrap();
    let text_seen = |table: &Table, n: u8| {
        table
            .seen_by(n)
            .iter()
            .any(|m| matches!(m, ServerMessage::Chat(c) if c.text == "I'm the doctor"))
    };
    assert!(text_seen(&table, 2) && text_seen(&table, 4));
    assert!(!text_seen(&table, 0) && !text_seen(&table, 3));
    assert!(table.seen_by(0).contains(&&ServerMessage::Whispered {
        from: slot(2),
        to: slot(4)
    }));

    // Mafia chat is for the Mafia, at night.
    assert_eq!(
        table.say(0, ChatChannel::Mafia, "by day?"),
        Err(ErrorCode::NotAllowedNow)
    );
    table.until_night();
    table.log.clear();
    table
        .say(0, ChatChannel::Mafia, "kill the sheriff")
        .unwrap();
    assert_eq!(table.seen_by(1).len(), 1);
    assert!(table.seen_by(4).is_empty());
    assert_eq!(
        table.say(2, ChatChannel::Mafia, "let me in"),
        Err(ErrorCode::NotAllowedNow)
    );
    assert_eq!(
        table.say(2, ChatChannel::General, "anyone?"),
        Err(ErrorCode::NotAllowedNow)
    );

    // Kill the Sheriff; the dead talk to the dead, and the Medium hears them at night.
    table.act(0, GameAction::Night(Some(NightAction::Target(slot(4)))));
    table.succeed_tonight();
    assert!(!table.game.player(slot(4)).unwrap().alive);
    assert_eq!(
        table.say(4, ChatChannel::General, "I was the sheriff"),
        Err(ErrorCode::NotAllowedNow)
    );
    table.until_night();
    table.log.clear();
    table.say(4, ChatChannel::Dead, "boo").unwrap();
    assert_eq!(
        table.seen_by(3).len(),
        1,
        "the Medium hears the dead at night"
    );
    assert!(table.seen_by(2).is_empty());
    table.log.clear();
    table.say(3, ChatChannel::Dead, "who killed you?").unwrap();
    let ServerMessage::Chat(message) = table.seen_by(4)[0] else {
        panic!()
    };
    assert_eq!(message.from, ChatSender::Medium);
}

#[test]
fn jailer_jails_by_day_and_talks_anonymously_at_night() {
    let mut table = Table::new(&[Role::Jailer, Role::Mafioso, Role::Doctor, Role::Sheriff]);
    table.act(0, GameAction::Jail(Some(slot(1))));
    table.next_phase(); // night 1
    assert!(
        table
            .seen_by(1)
            .contains(&&ServerMessage::Notices(vec![Notice::Jailed]))
    );
    assert_eq!(
        table.try_act(1, GameAction::Night(Some(NightAction::Target(slot(2))))),
        Err(ErrorCode::NotAllowedNow),
        "prisoners can't act"
    );
    assert_eq!(
        table.try_act(0, GameAction::Night(Some(NightAction::Activate))),
        Err(ErrorCode::NotAllowedNow),
        "no executions on night 1"
    );
    table.log.clear();
    table.say(0, ChatChannel::Jail, "why are you here").unwrap();
    let ServerMessage::Chat(message) = table.seen_by(1)[0] else {
        panic!()
    };
    assert_eq!(message.from, ChatSender::Jailer);
    assert!(table.seen_by(2).is_empty());

    table.until_voting();
    table.act(0, GameAction::Jail(Some(slot(1))));
    table.until_night();
    table.act(0, GameAction::Night(Some(NightAction::Activate)));
    table.succeed_tonight();
    // The only Mafia member is executed: Town wins.
    assert_eq!(table.game.result().unwrap().outcome, Outcome::Town);
}

#[test]
fn night_actions_are_checked_against_the_role() {
    let mut table = Table::new(&[
        Role::Vigilante,
        Role::Mafioso,
        Role::Godfather,
        Role::Doctor,
        Role::Sheriff,
        Role::Lookout,
        Role::Investigator,
    ]);
    table.until_night();
    let night = |a| GameAction::Night(Some(a));
    assert_eq!(
        table.try_act(0, night(NightAction::Target(slot(1)))),
        Err(ErrorCode::NotAllowedNow)
    );
    assert_eq!(
        table.try_act(1, night(NightAction::Target(slot(2)))),
        Err(ErrorCode::InvalidTarget)
    );
    assert_eq!(
        table.try_act(1, night(NightAction::Target(slot(1)))),
        Err(ErrorCode::InvalidTarget)
    );
    assert_eq!(
        table.try_act(4, night(NightAction::Activate)),
        Err(ErrorCode::InvalidTarget)
    );
    table.act(3, night(NightAction::Target(slot(3))));
    table.act(1, night(NightAction::Target(slot(4))));
    table.succeed_tonight();
    table.until_night();
    // The Doctor's one self-heal is spent.
    assert_eq!(
        table.try_act(3, night(NightAction::Target(slot(3)))),
        Err(ErrorCode::NoUsesLeft)
    );
    // The dead Sheriff can't act.
    assert_eq!(
        table.try_act(4, night(NightAction::Target(slot(1)))),
        Err(ErrorCode::NotAllowedNow)
    );
}

#[test]
fn the_mafioso_takes_over_when_the_godfather_dies() {
    let mut table = Table::new(&[
        Role::Godfather,
        Role::Mafioso,
        Role::Consigliere,
        Role::Vigilante,
        Role::Doctor,
        Role::Sheriff,
        Role::Lookout,
    ]);
    table.until_voting();
    table.put_on_trial(0, &[3, 4, 5, 6]);
    table.next_phase();
    for voter in [3, 4, 5, 6] {
        table.act(voter, GameAction::Judgement(Verdict::Guilty));
    }
    table.next_phase();
    table.next_phase();
    assert_eq!(table.game.player(slot(1)).unwrap().role, Role::Godfather);
    assert_eq!(table.game.player(slot(2)).unwrap().role, Role::Mafioso);
}

/// Plays many games with random roles and random (often invalid) inputs, checking that every
/// game ends and nobody sees another player's private messages.
#[test]
fn random_games_always_finish() {
    for seed in 0..150u64 {
        let mut rng = ChaCha8Rng::seed_from_u64(seed);
        let count = rng.random_range(webgame_protocol::MIN_PLAYERS..=webgame_protocol::MAX_PLAYERS);
        let (mut game, mut log) = Game::new(seats(count), seed, timers(), 0).unwrap();
        game.allow_rolls(seed % 2 == 0);
        let mut now = 0;
        let mut phases = 0;
        while !game.is_over() {
            phases += 1;
            assert!(phases < 4_000, "seed {seed} never finished");
            let all: Vec<PlayerSlot> = game.players().iter().map(|p| p.slot).collect();
            for from in &all {
                let pick = *all.choose(&mut rng).unwrap();
                let other = *all.choose(&mut rng).unwrap();
                let action = match rng.random_range(0..12) {
                    8 => GameAction::Minigame(MinigamePlay::Roll),
                    9 => check(rng.random_range(0..=MAX_CHANCE), rng.random_bool(0.5)),
                    10 => STRIKE,
                    11 => GameAction::Minigame(MinigamePlay::Guard(rng.random_bool(0.5))),
                    0 => GameAction::Vote(Some(pick)),
                    1 => GameAction::Judgement(
                        *[Verdict::Guilty, Verdict::Innocent, Verdict::Abstain]
                            .choose(&mut rng)
                            .unwrap(),
                    ),
                    2 => GameAction::Jail(Some(pick)),
                    3 => GameAction::Night(Some(NightAction::Activate)),
                    4 => GameAction::Night(Some(NightAction::TwoTargets(pick, other))),
                    5 => GameAction::SetLastWill(format!("seed {seed}")),
                    _ => GameAction::Night(Some(NightAction::Target(pick))),
                };
                if let Ok(out) = game.handle(*from, Input::Action(action), now) {
                    log.extend(out);
                }
                let _ = game
                    .handle(
                        *from,
                        Input::Chat {
                            channel: ChatChannel::Mafia,
                            text: "x".into(),
                        },
                        now,
                    )
                    .map(|out| log.extend(out));
            }
            // Stop partway through some phases, so moves land while fights are on.
            now = match game.wake_at() {
                Some(at) if rng.random_bool(0.3) => (now + 300).min(at),
                Some(at) => at,
                None => now,
            };
            log.extend(game.tick(now));
        }
        // Private messages always go to exactly one player, or the right group.
        for outgoing in &log {
            match &outgoing.message {
                ServerMessage::GameStarted(start) => {
                    assert_eq!(outgoing.to, Audience::One(start.you))
                }
                ServerMessage::Notices(_)
                | ServerMessage::Accepted(_)
                | ServerMessage::RoleChanged { .. }
                | ServerMessage::Minigame { .. }
                | ServerMessage::Fight(_)
                | ServerMessage::MinigameOver { .. } => {
                    assert!(matches!(outgoing.to, Audience::One(_)), "{outgoing:?}")
                }
                ServerMessage::Chat(chat) if chat.channel == ChatChannel::Mafia => {
                    let Audience::Many(readers) = &outgoing.to else {
                        panic!("mafia chat to all")
                    };
                    // Readers are the living Mafia at the time it was sent; none can be Town now
                    // unless an Amnesiac changed sides, which only adds Mafia.
                    assert!(
                        readers
                            .iter()
                            .all(|r| game.player(*r).unwrap().role.faction()
                                != webgame_protocol::Faction::Town)
                    );
                }
                _ => {}
            }
        }
    }
}

/// The minigames handed out over one night, stage by stage, with nobody playing them.
fn minigames_by_stage(table: &mut Table) -> Vec<(GamePhase, Vec<(u8, Minigame)>)> {
    let mut stages = Vec::new();
    while table.game.phase().is_night() {
        let given = table.next_stage();
        if table.game.phase().is_night() && !given.is_empty() {
            stages.push((table.game.phase().clone(), given));
        }
    }
    stages
}

fn over(table: &Table, n: u8) -> Vec<(MinigameResult, bool)> {
    table
        .seen_by(n)
        .into_iter()
        .filter_map(|m| match m {
            ServerMessage::MinigameOver { result, rolled } => Some((*result, *rolled)),
            _ => None,
        })
        .collect()
}

#[test]
fn every_living_player_plays_every_stage_and_fights_go_first() {
    let mut table = Table::new(&[
        Role::Mafioso,
        Role::Escort,
        Role::Doctor,
        Role::Sheriff,
        Role::Medium,
    ]);
    table.until_night();
    let target = |n| GameAction::Night(Some(NightAction::Target(slot(n))));
    table.act(0, target(3));
    table.act(1, target(4));
    table.act(2, target(3));
    table.act(3, target(0));
    let stages = minigames_by_stage(&mut table);
    assert_eq!(stages.len(), 1 + usize::from(ACTION_ROUNDS));
    for (_, given) in &stages {
        assert_eq!(given.len(), 5, "everyone plays something every stage");
    }
    let checks = |given: &[(u8, Minigame)]| -> Vec<u8> {
        given
            .iter()
            .filter(|(_, game)| *game == Minigame::SkillCheck)
            .map(|(n, _)| *n)
            .collect()
    };
    // Everyone plays a skill check, except the Mafioso and the Sheriff, who fight in the
    // first round they're both free.
    assert_eq!(checks(&stages[0].1), [0, 1, 2, 3, 4]);
    assert_eq!(checks(&stages[1].1), [1, 2, 4]);
    assert!(
        stages[1]
            .1
            .contains(&(0, Minigame::Fight { attacking: true }))
    );
    assert!(
        stages[1]
            .1
            .contains(&(3, Minigame::Fight { attacking: false }))
    );
    assert_eq!(checks(&stages[2].1), [0, 1, 2, 3, 4]);
}

#[test]
fn unplayed_minigames_are_bad_rounds_and_spare_the_victim() {
    let mut table = Table::new(&[Role::Mafioso, Role::Sheriff, Role::Doctor, Role::Lookout]);
    table.game.fix_spins(Some(false));
    table.until_night();
    table.act(0, GameAction::Night(Some(NightAction::Target(slot(1)))));
    table.act(1, GameAction::Night(Some(NightAction::Target(slot(0)))));
    table.log.clear();
    table.until_dawn();
    assert!(table.game.player(slot(1)).unwrap().alive);
    let failed = (MinigameResult::Failed, false);
    assert_eq!(
        over(&table, 0),
        [failed, (MinigameResult::Lost, false), failed]
    );
    assert_eq!(
        over(&table, 1),
        [failed, (MinigameResult::Won, false), failed]
    );
    let sheriff_learned = table
        .seen_by(1)
        .into_iter()
        .any(|m| matches!(m, ServerMessage::Notices(n) if n.iter().any(|n| matches!(n, Notice::SheriffResult { .. }))));
    assert!(!sheriff_learned, "a missed spin learns nothing");
}

#[test]
fn a_victim_who_wins_the_fight_survives() {
    let mut table = Table::new(&[Role::Mafioso, Role::Sheriff, Role::Doctor, Role::Lookout]);
    table.until_night();
    table.act(0, GameAction::Night(Some(NightAction::Target(slot(2)))));
    table.next_stage();
    table.next_stage(); // Kill, round 1
    table.log.clear();
    for _ in 0..FIGHT_HP {
        table.act(2, STRIKE);
        table.now += u64::from(STRIKE_WINDUP_MS);
        let out = table.game.tick(table.now);
        table.log.extend(out);
    }
    assert_eq!(over(&table, 2), [(MinigameResult::Won, false)]);
    assert_eq!(over(&table, 0), [(MinigameResult::Lost, false)]);
    assert_eq!(
        table.try_act(2, STRIKE),
        Ok(()),
        "moves after the fight are ignored"
    );
    table.until_dawn();
    assert!(table.game.player(slot(2)).unwrap().alive);
}

#[test]
fn a_fight_runs_past_its_round_until_a_knockout() {
    let mut table = Table::new(&[Role::Mafioso, Role::Sheriff, Role::Doctor, Role::Lookout]);
    table.until_night();
    table.act(0, GameAction::Night(Some(NightAction::Target(slot(2)))));
    table.next_stage();
    table.next_stage(); // Kill, round 1
    table.log.clear();
    let round_end = table.game.deadline().unwrap();
    table.now = round_end;
    let out = table.game.tick(table.now);
    table.log.extend(out);
    assert!(
        matches!(
            table.game.phase(),
            GamePhase::Night {
                stage: NightStage::Actions { round: 1 },
                ..
            }
        ),
        "the round runs on while the fight goes on"
    );
    for _ in 0..FIGHT_HP {
        table.act(0, STRIKE);
        table.now += u64::from(STRIKE_WINDUP_MS);
        let out = table.game.tick(table.now);
        table.log.extend(out);
    }
    assert_eq!(over(&table, 0), [(MinigameResult::Won, false)]);
    // Once it's decided, the round ends within a step.
    table.now += 1_000;
    let out = table.game.tick(table.now);
    table.log.extend(out);
    assert!(matches!(
        table.game.phase(),
        GamePhase::Night {
            stage: NightStage::Actions { round: 2 },
            ..
        }
    ));
}

#[test]
fn a_victim_attacked_twice_fights_each_attacker_in_turn() {
    let mut table = Table::new(&[
        Role::Mafioso,
        Role::SerialKiller,
        Role::Doctor,
        Role::Lookout,
        Role::Sheriff,
    ]);
    table.until_night();
    table.act(0, GameAction::Night(Some(NightAction::Target(slot(2)))));
    table.act(1, GameAction::Night(Some(NightAction::Target(slot(2)))));
    let stages = minigames_by_stage(&mut table);
    let fights = |round: usize| -> Vec<u8> {
        stages[round]
            .1
            .iter()
            .filter(|(_, game)| matches!(game, Minigame::Fight { .. }))
            .map(|(n, _)| *n)
            .collect()
    };
    let mut rounds = [fights(1), fights(2)];
    rounds.sort();
    assert_eq!(rounds, [vec![0, 2], vec![1, 2]]);
}

#[test]
fn actions_lock_once_choosing_ends() {
    let mut table = Table::new(&[Role::Mafioso, Role::Sheriff, Role::Doctor, Role::Lookout]);
    table.until_night();
    table.next_stage();
    assert_eq!(
        table.try_act(0, GameAction::Night(Some(NightAction::Target(slot(1))))),
        Err(ErrorCode::NotAllowedNow)
    );
    // Night chat goes on through every stage.
    assert_eq!(table.say(0, ChatChannel::Mafia, "too late"), Ok(()));
}

#[test]
fn a_skill_check_is_decided_once_done() {
    let mut table = Table::new(&[Role::Mafioso, Role::Sheriff, Role::Doctor, Role::Lookout]);
    table.until_night();
    table.act(1, GameAction::Night(Some(NightAction::Target(slot(0)))));
    assert_eq!(
        table.try_act(1, check(MAX_CHANCE, true)),
        Err(ErrorCode::NotAllowedNow),
        "no minigames while choosing"
    );
    table.until(|p| *p == night(1, NightStage::Actions { round: 1 }));
    assert_eq!(table.try_act(2, STRIKE), Err(ErrorCode::BadMessage));
    assert_eq!(
        table.try_act(2, check(MAX_CHANCE, true)),
        Ok(()),
        "everyone's skill check counts"
    );
    table.log.clear();
    assert_eq!(
        table.try_act(1, check(MAX_CHANCE + 1, true)),
        Err(ErrorCode::BadMessage)
    );
    table.act(1, check(40, false));
    table.act(1, check(80, false));
    assert!(over(&table, 1).is_empty(), "not done yet");
    table.act(1, check(MAX_CHANCE, true));
    assert_eq!(over(&table, 1), [(MinigameResult::Passed, false)]);
    assert_eq!(
        table.try_act(1, check(0, true)),
        Err(ErrorCode::NotAllowedNow)
    );
    table.until_dawn();
    assert!(
        table
            .seen_by(1)
            .contains(&&ServerMessage::Notices(vec![Notice::SheriffResult {
                target: slot(0),
                suspicious: true
            }]))
    );
}

#[test]
fn rolls_are_only_for_servers_that_allow_them() {
    let roll = GameAction::Minigame(MinigamePlay::Roll);
    let mut table = Table::new(&[Role::Mafioso, Role::Sheriff, Role::Doctor, Role::Lookout]);
    table.until_night();
    table.act(0, GameAction::Night(Some(NightAction::Target(slot(1)))));
    table.until(|p| *p == night(1, NightStage::Roleblock));
    assert_eq!(
        table.try_act(0, roll.clone()),
        Err(ErrorCode::NotAllowedNow)
    );

    let mut table = Table::new(&[Role::Mafioso, Role::Sheriff, Role::Doctor, Role::Lookout]);
    table.game.allow_rolls(true);
    table.until_night();
    table.act(0, GameAction::Night(Some(NightAction::Target(slot(1)))));
    table.act(1, GameAction::Night(Some(NightAction::Target(slot(0)))));
    // Everyone plays a skill check in the first stage; the Sheriff rolls theirs.
    table.until(|p| *p == night(1, NightStage::Roleblock));
    table.log.clear();
    table.act(1, roll.clone());
    assert!(matches!(over(&table, 1)[..], [(_, true)]));

    // The fight is in round 1. The victim rolls; the fight is decided for both of them.
    table.until(|p| *p == night(1, NightStage::Actions { round: 1 }));
    table.log.clear();
    table.act(1, roll.clone());
    let attacker = over(&table, 0);
    let victim = over(&table, 1);
    assert_eq!(attacker.len(), 1);
    assert!(attacker[0].1 && victim[0].1, "both are told it was rolled");
    assert_ne!(attacker[0].0, victim[0].0);
    // The other fighter rolling too changes nothing.
    table.act(0, roll);
    assert_eq!(over(&table, 0).len(), 1);
    // Every spin lands, so the attack goes ahead if the fight was won.
    let sheriff_died = attacker[0].0 == MinigameResult::Won;

    table.until_dawn();
    assert_eq!(table.game.player(slot(1)).unwrap().alive, !sheriff_died);
}

#[test]
fn a_reconnecting_player_gets_their_minigame_back() {
    let mut table = Table::new(&[Role::Mafioso, Role::Sheriff, Role::Doctor, Role::Lookout]);
    table.until_night();
    table.act(0, GameAction::Night(Some(NightAction::Target(slot(1)))));
    table.until(|p| {
        matches!(
            p,
            GamePhase::Night {
                stage: NightStage::Actions { .. },
                ..
            }
        )
    });
    table.act(0, STRIKE);
    let snapshot = table.game.snapshot(slot(1));
    assert!(snapshot.contains(&ServerMessage::Minigame {
        game: Minigame::Fight { attacking: false },
        ends_at_ms: table.game.deadline().unwrap(),
    }));
    let fight = snapshot.iter().find_map(|m| match m {
        ServerMessage::Fight(view) => Some(*view),
        _ => None,
    });
    assert_eq!(
        fight.unwrap().opponent.winding,
        Some((FightMove::Strike, STRIKE_WINDUP_MS))
    );
}

/// The pie changes a player was told of, in order.
fn chances(table: &Table, n: u8) -> Vec<(u8, i8)> {
    table
        .seen_by(n)
        .into_iter()
        .filter_map(|m| match m {
            ServerMessage::Chance { chance, change } => Some((*chance, *change)),
            _ => None,
        })
        .collect()
}

#[test]
fn a_good_round_adds_to_the_pie_and_a_bad_one_takes_away() {
    let mut table = Table::new(&[Role::Mafioso, Role::Sheriff, Role::Doctor, Role::Lookout]);
    table.until_night();
    table.act(1, GameAction::Night(Some(NightAction::Target(slot(0)))));
    table.log.clear();
    table.next_stage(); // Roleblock: the pie starts even
    assert_eq!(chances(&table, 1), [(PIE_START, 0)]);
    table.act(1, check(MAX_CHANCE, true));
    let up = PIE_START + PIE_STEP;
    assert_eq!(chances(&table, 1).last(), Some(&(up, PIE_STEP as i8)));
    table.next_stage(); // Actions 1: half is still a good round
    table.act(1, check(50, true));
    let up2 = up + PIE_STEP;
    assert_eq!(chances(&table, 1).last(), Some(&(up2, PIE_STEP as i8)));
    table.next_stage(); // Actions 2: never played, so a bad round when the stage ends
    table.next_stage();
    assert_eq!(
        chances(&table, 1).last(),
        Some(&(up2 - PIE_STEP, -(PIE_STEP as i8)))
    );
    assert_eq!(table.game.pie(slot(1)), up2 - PIE_STEP);
}

#[test]
fn every_pie_is_spun_and_decides_the_action() {
    for lands in [true, false] {
        let mut table = Table::new(&[Role::Mafioso, Role::Sheriff, Role::Doctor, Role::Lookout]);
        table.game.fix_spins(Some(lands));
        table.until_night();
        table.act(1, GameAction::Night(Some(NightAction::Target(slot(0)))));
        table.log.clear();
        table.until(|p| *p == night(1, NightStage::Spin));
        for n in 0..4 {
            let spins: Vec<_> = table
                .seen_by(n)
                .into_iter()
                .filter(|m| matches!(m, ServerMessage::Spin { .. }))
                .collect();
            assert_eq!(spins.len(), 1, "everyone's pie is spun");
        }
        table.until_dawn();
        let learned = table
            .seen_by(1)
            .into_iter()
            .any(|m| matches!(m, ServerMessage::Notices(n) if n.iter().any(|n| matches!(n, Notice::SheriffResult { .. }))));
        assert_eq!(learned, lands);
    }
}

#[test]
fn a_spin_lands_about_as_often_as_its_chance() {
    const NIGHTS: u64 = 200;
    let mut landed = 0;
    for seed in 0..NIGHTS {
        let mut table = Table::seeded(
            &[Role::Mafioso, Role::Sheriff, Role::Doctor, Role::Lookout],
            seed,
        );
        table.game.fix_spins(None);
        table.until_night();
        table.log.clear();
        // Three good rounds: 80%.
        for _ in 0..3 {
            table.next_stage();
            table.act(1, check(MAX_CHANCE, true));
        }
        table.until(|p| *p == night(1, NightStage::Spin));
        if table.seen_by(1).contains(&&ServerMessage::Spin {
            chance: 80,
            success: true,
        }) {
            landed += 1;
        }
    }
    let rate = landed as f64 / NIGHTS as f64;
    assert!((0.7..0.9).contains(&rate), "an 80% pie landed {rate}");
}

#[test]
fn an_attacker_who_wins_the_fight_still_needs_their_spin() {
    let mut table = Table::new(&[Role::Mafioso, Role::Sheriff, Role::Doctor, Role::Lookout]);
    table.game.fix_spins(Some(false));
    table.until_night();
    table.act(0, GameAction::Night(Some(NightAction::Target(slot(2)))));
    table.succeed_tonight();
    assert!(over(&table, 0).contains(&(MinigameResult::Won, false)));
    assert!(table.game.player(slot(2)).unwrap().alive);
}

#[test]
fn a_roleblock_lands_at_dawn_and_its_target_plays_on() {
    let mut table = Table::new(&[Role::Mafioso, Role::Escort, Role::Sheriff, Role::Doctor]);
    table.until_night();
    table.act(1, GameAction::Night(Some(NightAction::Target(slot(2)))));
    table.act(2, GameAction::Night(Some(NightAction::Target(slot(0)))));
    let stages = minigames_by_stage(&mut table);
    for (_, given) in &stages {
        assert!(
            given.contains(&(2, Minigame::SkillCheck)),
            "the Sheriff plays every stage"
        );
    }
    table.until_dawn();
    let learned = table
        .seen_by(2)
        .into_iter()
        .any(|m| matches!(m, ServerMessage::Notices(n) if n.iter().any(|n| matches!(n, Notice::SheriffResult { .. }))));
    assert!(!learned, "roleblocked at dawn");
}

#[test]
fn minigame_stages_add_the_countdown_and_choosing_does_not() {
    let intro = u64::from(webgame_protocol::MINIGAME_INTRO_MS);
    let fast = Timers::FAST;
    assert_eq!(fast.night_stage(NightStage::Choosing), fast.choosing);
    assert_eq!(
        fast.night_stage(NightStage::Roleblock),
        fast.roleblock + intro
    );
    assert_eq!(
        fast.night_stage(NightStage::Actions { round: 2 }),
        fast.action_round + intro
    );
    assert_eq!(
        Timers::uniform(1_000).night_stage(NightStage::Actions { round: 1 }),
        1_000
    );
    assert_eq!(
        fast.night_stage(NightStage::Spin),
        fast.spin,
        "no countdown before the spin"
    );
}
