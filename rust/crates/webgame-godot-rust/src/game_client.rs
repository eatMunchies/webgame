use godot::builtin::ColorChannelOrder;
use godot::classes::web_socket_peer::State as SocketState;
use godot::classes::{INode, Node, Time, WebSocketPeer};
use godot::prelude::*;
use webgame_client::{Command, HELP, State};
use webgame_protocol::{
    ACTION_ROUNDS, Appearance, ChatChannel, ClientMessage, DayStage, FIGHT_HP, Facing, FightMove,
    Fighter, GRAB_WINDUP_MS, GUARD_MS, GUARD_RAISE_MS, GameAction, GamePhase, LobbyCode,
    MAX_CHANCE, MAX_COORD, MINIGAME_INTRO_MS, Minigame, MinigamePlay, MinigameResult, Movement,
    NightStage, PROTOCOL_VERSION, PlayerSlot, STRIKE_WINDUP_MS, ServerMessage, decode, encode,
};

/// The connection to the game server. Add one to the scene tree (the Session autoload does)
/// and it talks to the server on its own, emitting signals as things happen.
///
/// Everything sent and received uses the `webgame-protocol` types, so the game and the server
/// can't disagree about a message. What the player knows (their role, who is alive, the phase)
/// is kept in the same `State` the terminal client uses, and so is the text shown for each
/// event, so both clients describe the game the same way.
///
/// It uses Godot's WebSocketPeer, which works in the web export as well as on desktop.
#[derive(GodotClass)]
#[class(base=Node)]
pub struct GameClient {
    base: Base<Node>,
    socket: Option<Gd<WebSocketPeer>>,
    /// Messages asked for before the socket opened, sent in order once it does. The first is
    /// always the hello.
    pending: Vec<ClientMessage>,
    open: bool,
    state: State,
    /// The last movement sent, so standing still sends nothing.
    sent_movement: Option<Movement>,
    /// When the last fight view arrived, in engine milliseconds, to count its timers down.
    fight_received_at: u64,
}

#[godot_api]
impl INode for GameClient {
    fn init(base: Base<Node>) -> Self {
        GameClient {
            base,
            socket: None,
            pending: Vec::new(),
            open: false,
            state: Self::app_state(),
            sent_movement: None,
            fight_received_at: 0,
        }
    }

    fn process(&mut self, _delta: f64) {
        self.poll();
    }
}

impl GameClient {
    /// A fresh client state for this app, which shows players, roles and actions on screen,
    /// so the log leaves those out (see `State::app`).
    fn app_state() -> State {
        State {
            app: true,
            ..State::default()
        }
    }
}

#[godot_api]
impl GameClient {
    /// How long the countdown before a skill check or fight lasts, in milliseconds. The server
    /// adds it to each night stage, so the overlay shows it without taking from the play time.
    #[constant]
    const MINIGAME_INTRO_MS: i64 = MINIGAME_INTRO_MS as i64;
    /// Every living player's success chance at the start of a night's minigames, out of 100.
    #[constant]
    const PIE_START: i64 = webgame_protocol::PIE_START as i64;
    /// How much a good round adds to the success chance, and a bad one takes away.
    #[constant]
    const PIE_STEP: i64 = webgame_protocol::PIE_STEP as i64;
    /// A skill check scoring at least this, out of 100, is a good round.
    #[constant]
    const GOOD_ROUND: i64 = webgame_protocol::GOOD_ROUND as i64;
    /// How long a guard stays up after it's raised, in milliseconds.
    #[constant]
    const GUARD_MS: i64 = GUARD_MS as i64;
    /// How long a guard takes to come up after it's raised, in milliseconds.
    #[constant]
    const GUARD_RAISE_MS: i64 = GUARD_RAISE_MS as i64;
    /// How long a strike takes to land after it's started, in milliseconds.
    #[constant]
    const STRIKE_WINDUP_MS: i64 = STRIKE_WINDUP_MS as i64;
    /// How long a grab takes to land after it's started, in milliseconds.
    #[constant]
    const GRAB_WINDUP_MS: i64 = GRAB_WINDUP_MS as i64;

    /// The server said hello back: the player is identified and can create or join a lobby.
    #[signal]
    fn connected();

    /// The connection closed or couldn't be made. `reason` says why, for showing the player.
    #[signal]
    fn disconnected(reason: GString);

    /// Who is in the lobby, or who is alive in the game, changed. Read `members()`.
    #[signal]
    fn members_changed();

    /// The game moved to a new phase (or the lobby closed). Read `phase_label()`.
    #[signal]
    fn phase_changed();

    /// Players died: at dawn (an empty array when nobody did, so the morning can say so) or by
    /// execution. Each is a Dictionary with `lot`, `name`, `role`, `will` (possibly ""),
    /// `causes` (an Array of phrases like "killed by the Mafia") and `executed`.
    #[signal]
    fn deaths_announced(deaths: VarArray);

    /// A line of text for the game log, and what kind of line it is, so the log can color it:
    /// `chat` (what players said), `whisper` (whispers, and the notice that someone whispered),
    /// `game` (your role, night results, deaths, votes and other
    /// events) or `system` (the lobby, the connection, errors and help). `lot` is the lot of the
    /// player who said it, for a chat line from a player, or -1.
    #[signal]
    fn log_line(text: GString, kind: GString, lot: i64);

    /// The server refused something, for example joining a lobby that doesn't exist.
    #[signal]
    fn server_error(message: GString);

    /// Another player's character moved. `facing` is a `Character.Facing` value.
    #[signal]
    fn player_moved(lot: i64, position: Vector2, facing: i64, walking: bool);

    /// What the player can do changed (a new phase, a vote counted, a choice confirmed).
    /// Read `actions()`.
    #[signal]
    fn actions_changed();

    /// The player's minigame started, ended, or (in a fight) changed. Read `minigame()` and
    /// `fight()`.
    #[signal]
    fn minigame_changed();

    /// Opens a connection to `url` (like `ws://127.0.0.1:9090/ws`) as `username`. Returns ""
    /// when the connection is under way, or a message saying why it couldn't start. Anything
    /// asked for before the server answers is sent once it does.
    #[func]
    fn connect_to_server(&mut self, url: GString, username: GString) -> GString {
        self.disconnect_from_server();
        let mut socket = WebSocketPeer::new_gd();
        let error = socket.connect_to_url(&url);
        if error != godot::global::Error::OK {
            return text(format!("Couldn't connect to {url}: {error:?}"));
        }
        self.socket = Some(socket);
        self.pending = vec![ClientMessage::Hello {
            version: PROTOCOL_VERSION,
            username: username.to_string(),
        }];
        GString::new()
    }

    /// Closes the connection, if there is one, and forgets the lobby and game.
    #[func]
    fn disconnect_from_server(&mut self) {
        if let Some(mut socket) = self.socket.take() {
            socket.close();
        }
        self.open = false;
        self.pending.clear();
        self.state = Self::app_state();
        self.sent_movement = None;
    }

    /// Whether the server has accepted this player's hello.
    #[func]
    fn is_online(&self) -> bool {
        self.open && self.state.user_id.is_some()
    }

    #[func]
    fn create_lobby(&mut self) {
        self.send(ClientMessage::CreateLobby);
    }

    /// Asks to join a lobby. Returns "" when the code is well formed and the request was sent,
    /// or a message saying what's wrong with the code. The server can still refuse, with
    /// `server_error`.
    #[func]
    fn join_lobby(&mut self, code: GString) -> GString {
        match LobbyCode::parse(&code.to_string()) {
            Ok(code) => {
                self.send(ClientMessage::JoinLobby { code });
                GString::new()
            }
            Err(err) => text(capitalize(&err.to_string())),
        }
    }

    #[func]
    fn leave_lobby(&mut self) {
        self.send(ClientMessage::LeaveLobby);
    }

    #[func]
    fn start_game(&mut self) {
        self.send(ClientMessage::StartGame);
    }

    /// Tells everyone where this player's character is. Call it every frame or on a timer;
    /// only changes are sent. `facing` is a `Character.Facing` value.
    #[func]
    fn send_movement(&mut self, position: Vector2, facing: i64, walking: bool) {
        if self.state.lobby.is_none() {
            return;
        }
        let coord = |value: f32| (value.round() as i32).clamp(0, MAX_COORD);
        let movement = Movement {
            x: coord(position.x),
            y: coord(position.y),
            facing: u8::try_from(facing)
                .ok()
                .and_then(Facing::from_index)
                .unwrap_or_default(),
            walking,
        };
        if self.sent_movement != Some(movement) {
            self.sent_movement = Some(movement);
            self.send(ClientMessage::Move(movement));
        }
    }

    /// Tells everyone how this player's character and house look: the fields of a
    /// `CharacterAppearance`, with `items` mapping slot names to item names, and `house` mapping
    /// the house layers the player picked to their styles.
    #[func]
    fn set_appearance(
        &mut self,
        body_type: GString,
        gender: GString,
        skin_color: Color,
        items: VarDictionary,
        house: VarDictionary,
    ) {
        self.send(ClientMessage::SetAppearance(Appearance {
            body_type: body_type.to_string(),
            gender: gender.to_string(),
            skin_color: skin_color.to_u32(ColorChannelOrder::RGBA),
            items: sorted_pairs(&items),
            house: sorted_pairs(&house),
        }));
    }

    /// Where everyone else's character last was, one Dictionary each: `lot`, `position`
    /// (Vector2), `facing` and `walking`. For placing players when the town opens; after that,
    /// `player_moved` reports each move.
    #[func]
    fn positions(&self) -> Array<VarDictionary> {
        self.state
            .positions
            .iter()
            .map(|(slot, movement)| {
                vdict! {
                    "lot" => i64::from(slot.0),
                    "position" => position(movement),
                    "facing" => i64::from(movement.facing.index()),
                    "walking" => movement.walking,
                }
            })
            .collect()
    }

    /// What the player can do right now, as buttons, one Dictionary each: `label`, `command`
    /// (pass it to `submit` when pressed), `lot` (the player it is aimed at, or -1 for a button
    /// that stands alone) and `selected` (whether it is the current choice).
    #[func]
    fn actions(&self) -> Array<VarDictionary> {
        self.state
            .actions()
            .into_iter()
            .map(|action| {
                vdict! {
                    "label" => &text(&action.label),
                    "command" => &text(&action.command),
                    "lot" => action.target.map_or(-1, |slot| i64::from(slot.0)),
                    "selected" => action.selected,
                }
            })
            .collect()
    }

    /// Replaces the player's last will, which everyone reads when they die. Unlike `/will`,
    /// this can also clear it.
    #[func]
    fn set_last_will(&mut self, will: GString) {
        self.state.will = will.to_string();
        self.send(ClientMessage::Game(GameAction::SetLastWill(
            will.to_string(),
        )));
    }

    /// Says whether this player is ready for the next game (the briefing's box). The host can
    /// start once everyone is.
    #[func]
    fn set_ready(&mut self, ready: bool) {
        self.send(ClientMessage::SetReady(ready));
    }

    /// The player's last will as they last set it.
    #[func]
    fn last_will(&self) -> GString {
        text(&self.state.will)
    }

    /// Handles a line the player typed, exactly like the terminal client: plain text is chat
    /// on whatever channel they can use now, and `/vote 3`, `/target 2`, `/will ...` and the
    /// rest are actions. Returns "" when it was sent, or a message saying what was wrong.
    /// Commands that only show information (`/help`, `/role`) come back through `log_line`.
    #[func]
    fn submit(&mut self, line: GString) -> GString {
        let command = match webgame_client::parse(&line.to_string(), &self.state) {
            Ok(command) => command,
            Err(err) => return text(err),
        };
        let mut kind = LINE_GAME;
        let text = match command {
            Command::Send(message) => {
                if let ClientMessage::Game(GameAction::SetLastWill(will)) = &message {
                    self.state.will = will.clone();
                }
                self.send(message);
                return GString::new();
            }
            Command::Players => self.state.players_text(),
            Command::Role => self.state.role_text(),
            Command::Roles => self.state.roles_text(),
            Command::CopyFrom(slot) => {
                let line = self.state.copy_from(slot);
                self.signals().actions_changed().emit();
                line
            }
            Command::Help => {
                kind = LINE_SYSTEM;
                HELP.to_string()
            }
            Command::Quit => {
                self.leave_lobby();
                return GString::new();
            }
        };
        self.signals()
            .log_line()
            .emit(&GString::from(&text), &GString::from(kind), -1);
        GString::new()
    }

    /// Says `line` as plain chat, on the channel plain typed text would go to, even when it
    /// starts with `/`: the Last will box's Paste to chat sends the will's lines this way.
    /// Returns "" when it was sent, or a message saying what was wrong.
    #[func]
    fn say(&mut self, line: GString) -> GString {
        match webgame_client::say(line.to_string().trim(), &self.state) {
            Ok(Command::Send(message)) => {
                self.send(message);
                GString::new()
            }
            Ok(_) => GString::new(),
            Err(err) => text(err),
        }
    }

    /// Puts the client in a canned game state, for the style gallery: a lobby, a day, a night,
    /// as player 1 (or a late spectator) would see it, built by running the real game rules
    /// (see fixtures.rs). Anything the client knew before is dropped first; `reset` only does
    /// that. Returns "" or what went wrong.
    #[func]
    fn load_fixture(&mut self, name: GString) -> GString {
        self.disconnect_from_server();
        self.state = Self::app_state();
        let name = name.to_string();
        if name != "reset" {
            match crate::fixtures::build(&name, unix_ms()) {
                Ok(messages) => {
                    for message in messages {
                        self.receive(message);
                    }
                }
                Err(err) => return text(err),
            }
        }
        self.signals().members_changed().emit();
        self.signals().phase_changed().emit();
        self.signals().actions_changed().emit();
        self.signals().minigame_changed().emit();
        GString::new()
    }

    /// Whether this player can whisper to the player on `lot` now: both alive, by day, and
    /// neither of them on trial.
    #[func]
    fn can_whisper(&self, lot: i64) -> bool {
        u8::try_from(lot).is_ok_and(|lot| self.state.can_whisper(PlayerSlot(lot)))
    }

    /// This player's role, for the role card: `name` ("Sheriff"), `category` ("Town
    /// Investigative"), `faction` ("Town"), `ability`, `goal`, `target` (an Executioner's
    /// target's name, or "") and `team` (fellow Mafia as "Name (Role)" lines). `spectator` is
    /// true for someone who joined a game in progress, who has no role. Empty before a game.
    #[func]
    fn role_info(&self) -> VarDictionary {
        if self.state.spectator {
            return vdict! { "spectator" => true };
        }
        let Some(role) = self.state.role else {
            return VarDictionary::new();
        };
        let faction = match role.faction() {
            webgame_protocol::Faction::Town => "Town",
            webgame_protocol::Faction::Mafia => "Mafia",
            webgame_protocol::Faction::Neutral => "Neutral",
        };
        let team: Array<GString> = self
            .state
            .team
            .iter()
            .map(|member| {
                text(format!(
                    "{} ({})",
                    self.state.name(member.slot),
                    member.role.name()
                ))
            })
            .collect();
        vdict! {
            "spectator" => false,
            "name" => role.name(),
            "category" => role.category().name(),
            "faction" => faction,
            "ability" => role.ability(),
            "goal" => role.goal(),
            "target" => &text(
                self.state
                    .executioner_target
                    .map(|slot| self.state.name(slot))
                    .unwrap_or_default()
            ),
            "team" => &team,
        }
    }

    /// The lobby code, or "" when not in a lobby.
    #[func]
    fn lobby_code(&self) -> GString {
        self.state
            .lobby
            .as_ref()
            .map(|lobby| GString::from(lobby.code.as_str()))
            .unwrap_or_default()
    }

    #[func]
    fn is_host(&self) -> bool {
        match (&self.state.lobby, self.state.user_id) {
            (Some(lobby), Some(me)) => lobby.host == me,
            _ => false,
        }
    }

    /// Whether a game is being played (not in the lobby, not over).
    #[func]
    fn in_game(&self) -> bool {
        self.state.in_game()
    }

    /// This player's lot, from 0, or -1 when they don't have one.
    #[func]
    fn my_lot(&self) -> i32 {
        let Some(me) = self.state.user_id else {
            return -1;
        };
        self.state
            .lobby
            .as_ref()
            .and_then(|lobby| lobby.members.iter().find(|m| m.user_id == me))
            .map(|member| i32::from(member.slot.0))
            .unwrap_or(-1)
    }

    /// Everyone in the lobby, one Dictionary each, in lot order:
    /// `lot` (int, from 0), `number` (int, the number players type, from 1), `name`,
    /// `user_id` (String, stable for a username), `connected`, `alive` (always true outside a
    /// game), `is_host`, `is_me`, `ready` (they've ticked the briefing's box for the next
    /// game; always false during one), `role` (their role once it is public, when they die or the
    /// game ends, else ""), `votes` (votes on them during voting, else 0), and `appearance`: a
    /// Dictionary with the fields of a
    /// `CharacterAppearance` plus `house` (picked house layers to styles), or null until their
    /// client sends it.
    #[func]
    fn members(&self) -> Array<VarDictionary> {
        let mut out = Array::new();
        let Some(lobby) = &self.state.lobby else {
            return out;
        };
        let mut members = lobby.members.clone();
        members.sort_by_key(|m| m.slot);
        let tally = self.state.vote_tally();
        for member in members {
            let alive = self
                .state
                .players
                .iter()
                .find(|p| p.slot == member.slot)
                .is_none_or(|p| p.alive);
            out.push(&vdict! {
                "lot" => i64::from(member.slot.0),
                "number" => i64::from(member.slot.0) + 1,
                "name" => &GString::from(&member.name),
                "user_id" => &text(member.user_id.0.to_string()),
                "connected" => member.connected,
                "alive" => alive,
                "is_host" => member.user_id == lobby.host,
                "is_me" => Some(member.user_id) == self.state.user_id,
                "ready" => member.ready,
                "role" => &self
                    .state
                    .revealed
                    .get(&member.slot)
                    .map(|role| GString::from(role.name()))
                    .unwrap_or_default(),
                "votes" => tally.get(&member.slot).copied().unwrap_or(0) as i64,
                "appearance" => &member
                    .appearance
                    .as_ref()
                    .map_or(Variant::nil(), |look| appearance(look).to_variant()),
            });
        }
        out
    }

    /// The phase and the time left in it, like "Day 1 Voting, 3 trials left 0:42".
    #[func]
    fn phase_label(&self) -> GString {
        text(self.state.clock(unix_ms()))
    }

    /// The phase in parts, for the HUD's clock: `title` ("Day 2", "Night 1", "Lobby" or "Game
    /// over"), `stage` (like "Voting (2 trials left)" or "Defense: Bram", "" when there is
    /// none), `seconds_left` (whole seconds, rounded up, or -1 when the phase has no end),
    /// `night`, `voting` (whether the day's vote is open), `kind` (the day stage in one word:
    /// "morning", "discussion", "voting", "defense", "judgement", "last_words" or "execution";
    /// "" otherwise) and `accused` (the lot of the player on trial or being executed, or -1).
    #[func]
    fn phase_info(&self) -> VarDictionary {
        let name = |slot: &PlayerSlot| self.plain_name(*slot);
        let (title, stage) = match &self.state.phase {
            GamePhase::Lobby => ("Lobby".to_string(), String::new()),
            GamePhase::GameOver => ("Game over".to_string(), String::new()),
            GamePhase::Day { day, stage } => {
                let stage = match stage {
                    DayStage::Morning => "Morning".to_string(),
                    DayStage::Discussion => "Discussion".to_string(),
                    DayStage::Voting { trials_left: 1 } => "Voting (last trial)".to_string(),
                    DayStage::Voting { trials_left } => {
                        format!("Voting ({trials_left} trials left)")
                    }
                    DayStage::Defense { accused } => format!("Defense: {}", name(accused)),
                    DayStage::Judgement { accused } => format!("Judgement: {}", name(accused)),
                    DayStage::LastWords { accused } => format!("Last words: {}", name(accused)),
                    DayStage::Execution { accused } => format!("Execution: {}", name(accused)),
                };
                (format!("Day {day}"), stage)
            }
            GamePhase::Night { night, stage } => {
                let stage = match stage {
                    NightStage::Choosing => "Choose your action".to_string(),
                    NightStage::Roleblock => "Roleblocks".to_string(),
                    NightStage::Actions { round } => format!("Actions {round}/{ACTION_ROUNDS}"),
                    NightStage::Spin => "Spin".to_string(),
                };
                (format!("Night {night}"), stage)
            }
        };
        let timed = self.state.ends_at_ms != 0
            && !matches!(self.state.phase, GamePhase::Lobby | GamePhase::GameOver);
        let seconds_left = if timed {
            self.state
                .ends_at_ms
                .saturating_sub(unix_ms())
                .div_ceil(1000) as i64
        } else {
            -1
        };
        let (kind, accused) = match &self.state.phase {
            GamePhase::Day { stage, .. } => match stage {
                DayStage::Morning => ("morning", None),
                DayStage::Discussion => ("discussion", None),
                DayStage::Voting { .. } => ("voting", None),
                DayStage::Defense { accused } => ("defense", Some(*accused)),
                DayStage::Judgement { accused } => ("judgement", Some(*accused)),
                DayStage::LastWords { accused } => ("last_words", Some(*accused)),
                DayStage::Execution { accused } => ("execution", Some(*accused)),
            },
            _ => ("", None),
        };
        vdict! {
            "kind" => kind,
            "accused" => accused.map_or(-1, |slot| i64::from(slot.0)),
            "title" => &text(title),
            "stage" => &text(stage),
            "seconds_left" => seconds_left,
            "night" => self.state.phase.is_night(),
            "voting" => matches!(
                self.state.phase,
                GamePhase::Day {
                    stage: DayStage::Voting { .. },
                    ..
                }
            ),
        }
    }

    /// How many votes put someone on trial, from the server's last count, or 0 before one.
    #[func]
    fn votes_needed(&self) -> i64 {
        i64::from(self.state.votes_needed)
    }

    /// Where plain typed text goes right now: "lobby", "town", "jail", "mafia" or "dead", or
    /// "" when nobody can hear the player. Whispers are typed as `/w N text`, so they never
    /// show here.
    #[func]
    fn chat_channel(&self) -> GString {
        let channel = match webgame_client::chat_channel(&self.state) {
            Some(ChatChannel::Lobby) => "lobby",
            Some(ChatChannel::General) => "town",
            Some(ChatChannel::Whisper { .. }) => "whisper",
            Some(ChatChannel::Jail) => "jail",
            Some(ChatChannel::Mafia) => "mafia",
            Some(ChatChannel::Dead) => "dead",
            None => "",
        };
        text(channel)
    }

    /// Whether it is night, for dimming the town.
    #[func]
    fn is_night(&self) -> bool {
        self.state.phase.is_night()
    }

    /// The player's role, like "Sheriff", or "" before a game starts.
    #[func]
    fn role_name(&self) -> GString {
        if self.state.spectator {
            return "Spectator".into();
        }
        self.state
            .role
            .map(|role| GString::from(role.name()))
            .unwrap_or_default()
    }

    /// Every command `submit` understands, one per line.
    #[func]
    fn help_text(&self) -> GString {
        HELP.into()
    }

    /// This player's success chance tonight (their pie), once the night's minigames have begun:
    /// `chance` (0 to 100) and `change` (how the last round moved it: plus or minus a step, or 0
    /// when it started). An empty Dictionary outside the minigames.
    #[func]
    fn pie(&self) -> VarDictionary {
        match self.state.pie {
            Some(chance) => vdict! {
                "chance" => i64::from(chance),
                "change" => i64::from(self.state.pie_change),
            },
            None => VarDictionary::new(),
        }
    }

    /// How this player's pie landed at the Spin, the end of the night: `chance` (0 to 100) and
    /// `success` (whether it landed in it). An empty Dictionary until then.
    #[func]
    fn spin(&self) -> VarDictionary {
        match self.state.spin {
            Some((chance, success)) => vdict! {
                "chance" => i64::from(chance),
                "success" => success,
            },
            None => VarDictionary::new(),
        }
    }

    /// The player's minigame in this stage of the night, or an empty Dictionary when they have
    /// none: `kind` ("skill_check", "fight" or "passive"), `attacking` (in a fight, whether
    /// they are the attacker), `ends_in_ms`, `result` ("" while it is being played, then
    /// "passed", "failed", "won" or "lost") and `rolled` (whether the server decided it).
    #[func]
    fn minigame(&self) -> VarDictionary {
        let Some(minigame) = &self.state.minigame else {
            return VarDictionary::new();
        };
        let kind = match minigame.game {
            Minigame::SkillCheck => "skill_check",
            Minigame::Fight { .. } => "fight",
            Minigame::Passive => "passive",
        };
        let result = match minigame.result {
            None => "",
            Some(MinigameResult::Passed) => "passed",
            Some(MinigameResult::Failed) => "failed",
            Some(MinigameResult::Won) => "won",
            Some(MinigameResult::Lost) => "lost",
        };
        vdict! {
            "kind" => &text(kind),
            "attacking" => matches!(minigame.game, Minigame::Fight { attacking: true }),
            "ends_in_ms" => minigame.ends_at_ms.saturating_sub(unix_ms()) as i64,
            "result" => &text(result),
            "rolled" => minigame.rolled,
        }
    }

    /// Whether the player has a minigame up, so walking can wait.
    #[func]
    fn has_minigame(&self) -> bool {
        self.state.minigame.is_some()
    }

    /// The fight the player is in, counted down to now, or an empty Dictionary outside one:
    /// `you` and `opponent`, each with `hp`, `guard_raised` (up or coming up), `guarding` (up
    /// and blocking), `raising_ms` (until it's up), `guard_ms` (until it drops),
    /// `guard_cooldown_ms` (until another can be raised), `move` ("", "strike" or "grab"),
    /// `windup_ms` (how long that move takes), `lands_in_ms` and `staggered_ms`; and `max_hp`.
    #[func]
    fn fight(&self) -> VarDictionary {
        let Some(view) = self.state.minigame.as_ref().and_then(|m| m.fight) else {
            return VarDictionary::new();
        };
        let elapsed = Time::singleton()
            .get_ticks_msec()
            .saturating_sub(self.fight_received_at);
        let elapsed = u32::try_from(elapsed).unwrap_or(u32::MAX);
        vdict! {
            "you" => &fighter(&view.you, elapsed),
            "opponent" => &fighter(&view.opponent, elapsed),
            "max_hp" => i64::from(FIGHT_HP),
        }
    }

    /// Reports how the player's skill check is going: the chance it should pass, from 0 to 1,
    /// and whether they are done, which has the server decide it now.
    #[func]
    fn report_check(&mut self, chance: f64, done: bool) {
        let chance = (chance.clamp(0.0, 1.0) * f64::from(MAX_CHANCE)).round() as u8;
        self.send(ClientMessage::Game(GameAction::Minigame(
            MinigamePlay::Check { chance, done },
        )));
    }

    /// Starts a move in the player's fight: "strike" or "grab".
    #[func]
    fn fight_move(&mut self, name: GString) {
        let play = match name.to_string().as_str() {
            "strike" => FightMove::Strike,
            "grab" => FightMove::Grab,
            other => {
                godot_error!("GameClient: no fight move called {other:?}");
                return;
            }
        };
        self.send(ClientMessage::Game(GameAction::Minigame(
            MinigamePlay::Move(play),
        )));
    }

    /// Raises or lowers the player's guard in their fight.
    #[func]
    fn fight_guard(&mut self, up: bool) {
        self.send(ClientMessage::Game(GameAction::Minigame(
            MinigamePlay::Guard(up),
        )));
    }
}

impl GameClient {
    fn send(&mut self, message: ClientMessage) {
        match (&mut self.socket, self.open) {
            (Some(socket), true) => {
                socket.send(&PackedByteArray::from(encode(&message).as_slice()));
            }
            _ => self.pending.push(message),
        }
    }

    fn poll(&mut self) {
        let Some(socket) = &mut self.socket else {
            return;
        };
        socket.poll();
        let ready = socket.get_ready_state();
        if ready == SocketState::OPEN && !self.open {
            self.open = true;
            for message in std::mem::take(&mut self.pending) {
                self.send(message);
            }
        }
        let mut received = Vec::new();
        if let Some(socket) = &mut self.socket {
            while socket.get_available_packet_count() > 0 {
                let packet = socket.get_packet();
                if socket.was_string_packet() {
                    continue;
                }
                match decode::<ServerMessage>(packet.as_slice()) {
                    Ok(message) => received.push(message),
                    Err(err) => {
                        godot_error!("GameClient: unreadable message: {err}");
                    }
                }
            }
        }
        for message in received {
            self.receive(message);
        }
        if ready == SocketState::CLOSED {
            let reason = match &self.socket {
                Some(socket) if self.open => {
                    let reason = socket.get_close_reason().to_string();
                    if reason.is_empty() {
                        "The server closed the connection.".to_string()
                    } else {
                        reason
                    }
                }
                _ => "Couldn't reach the server. Is it running?".to_string(),
            };
            self.disconnect_from_server();
            self.signals().members_changed().emit();
            self.signals().disconnected().emit(&GString::from(&reason));
        }
    }

    fn receive(&mut self, message: ServerMessage) {
        if let ServerMessage::Moved { slot, movement } = message {
            self.state.positions.insert(slot, movement);
            self.signals().player_moved().emit(
                i64::from(slot.0),
                position(&movement),
                i64::from(movement.facing.index()),
                movement.walking,
            );
            return;
        }
        if matches!(message, ServerMessage::Lobby(_)) && self.my_slot().is_none() {
            // A new lobby: send this player's position again so the others see them.
            self.sent_movement = None;
        }
        let welcome = matches!(message, ServerMessage::Welcome { .. });
        let members = matches!(
            message,
            ServerMessage::Lobby(_)
                | ServerMessage::LeftLobby
                | ServerMessage::GameStarted(_)
                | ServerMessage::Deaths(_)
                | ServerMessage::GameOver(_)
        );
        let phase = matches!(
            message,
            ServerMessage::Phase { .. } | ServerMessage::GameOver(_) | ServerMessage::LeftLobby
        );
        let error = match &message {
            ServerMessage::Error(err) => Some(err.message.clone()),
            _ => None,
        };
        let minigame = matches!(
            message,
            ServerMessage::Minigame { .. }
                | ServerMessage::Fight(_)
                | ServerMessage::MinigameOver { .. }
                | ServerMessage::Chance { .. }
                | ServerMessage::Spin { .. }
        );
        if matches!(message, ServerMessage::Fight(_)) {
            self.fight_received_at = Time::singleton().get_ticks_msec();
        }
        let kind = line_kind(&message);
        let speaker = match &message {
            ServerMessage::Chat(chat) => match chat.from {
                webgame_protocol::ChatSender::Player(slot) => i64::from(slot.0),
                _ => -1,
            },
            _ => -1,
        };
        let deaths = match &message {
            ServerMessage::Deaths(reports) => Some(self.death_list(reports)),
            _ => None,
        };
        let before = self.state.phase.clone();
        let lines = self.state.apply(message);
        if welcome {
            self.signals().connected().emit();
        }
        if let Some(error) = error {
            self.signals().server_error().emit(&GString::from(&error));
        }
        for line in lines {
            self.signals()
                .log_line()
                .emit(&GString::from(&line), &GString::from(kind), speaker);
        }
        if members {
            self.signals().members_changed().emit();
        }
        if phase || before != self.state.phase {
            self.signals().phase_changed().emit();
        }
        if let Some(deaths) = deaths {
            self.signals().deaths_announced().emit(&deaths);
        }
        if minigame || before != self.state.phase {
            self.signals().minigame_changed().emit();
        }
        self.signals().actions_changed().emit();
    }

    /// A player's name alone, without the number `State::name` adds, for labels that have
    /// little room.
    /// The deaths in a Deaths message, as `deaths_announced` hands them to the client.
    fn death_list(&self, reports: &[webgame_protocol::DeathReport]) -> VarArray {
        let mut out = VarArray::new();
        for report in reports {
            let causes: VarArray = report
                .causes
                .iter()
                .map(|c| GString::from(webgame_client::cause(*c)).to_variant())
                .collect();
            let executed = report
                .causes
                .contains(&webgame_protocol::DeathCause::Lynched);
            out.push(
                &vdict! {
                    "lot" => i64::from(report.slot.0),
                    "name" => &text(self.plain_name(report.slot)),
                    "role" => &text(report.role.to_string()),
                    "will" => &text(report.will.clone()),
                    "causes" => &causes,
                    "executed" => executed,
                }
                .to_variant(),
            );
        }
        out
    }

    fn plain_name(&self, slot: PlayerSlot) -> String {
        let from_game = self.state.players.iter().find(|p| p.slot == slot);
        let from_lobby = || {
            let lobby = self.state.lobby.as_ref()?;
            lobby.members.iter().find(|m| m.slot == slot)
        };
        from_game
            .map(|p| p.name.clone())
            .or_else(|| from_lobby().map(|m| m.name.clone()))
            .unwrap_or_else(|| "?".into())
    }

    fn my_slot(&self) -> Option<PlayerSlot> {
        let me = self.state.user_id?;
        let lobby = self.state.lobby.as_ref()?;
        lobby
            .members
            .iter()
            .find(|m| m.user_id == me)
            .map(|m| m.slot)
    }
}

/// The time by the system clock, in Unix milliseconds, as the server counts it.
fn unix_ms() -> u64 {
    (Time::singleton().get_unix_time_from_system() * 1000.0) as u64
}

/// One side of a fight, `elapsed` milliseconds after the server sent it.
pub(crate) fn fighter(fighter: &Fighter, elapsed: u32) -> VarDictionary {
    let (name, windup, lands_in) = match fighter.winding {
        Some((play, left)) => {
            let name = match play {
                FightMove::Strike => "strike",
                FightMove::Grab => "grab",
            };
            (name, play.windup_ms(), left.saturating_sub(elapsed))
        }
        None => ("", 0, 0),
    };
    vdict! {
        "hp" => i64::from(fighter.hp),
        "guard_raised" => fighter.guard_ms > elapsed,
        "guarding" => fighter.raising_ms <= elapsed && fighter.guard_ms > elapsed,
        "raising_ms" => i64::from(fighter.raising_ms.saturating_sub(elapsed)),
        "guard_ms" => i64::from(fighter.guard_ms.saturating_sub(elapsed)),
        "guard_cooldown_ms" => i64::from(fighter.guard_cooldown_ms.saturating_sub(elapsed)),
        "move" => &text(name),
        "windup_ms" => i64::from(windup),
        "lands_in_ms" => i64::from(lands_in),
        "staggered_ms" => i64::from(fighter.staggered_ms.saturating_sub(elapsed)),
    }
}

fn position(movement: &Movement) -> Vector2 {
    Vector2::new(movement.x as f32, movement.y as f32)
}

fn appearance(appearance: &Appearance) -> VarDictionary {
    let [r, g, b, a] = appearance.skin_color.to_be_bytes();
    vdict! {
        "body_type" => &text(&appearance.body_type),
        "gender" => &text(&appearance.gender),
        "skin_color" => Color::from_rgba8(r, g, b, a),
        "items" => &dictionary(&appearance.items),
        "house" => &dictionary(&appearance.house),
    }
}

/// A Godot Dictionary of name pairs, like slot to item.
fn dictionary(pairs: &[(String, String)]) -> VarDictionary {
    pairs
        .iter()
        .map(|(key, value)| (text(key).to_variant(), text(value).to_variant()))
        .collect()
}

/// The entries of a Godot Dictionary as text pairs, sorted so the same choices always make the
/// same message.
fn sorted_pairs(dictionary: &VarDictionary) -> Vec<(String, String)> {
    let mut pairs: Vec<(String, String)> = dictionary
        .iter_shared()
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .collect();
    pairs.sort();
    pairs
}

/// Converts Rust text for Godot.
fn text(value: impl AsRef<str>) -> GString {
    GString::from(value.as_ref())
}

fn capitalize(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect::<String>() + ".",
        None => String::new(),
    }
}

const LINE_CHAT: &str = "chat";
const LINE_WHISPER: &str = "whisper";
const LINE_GAME: &str = "game";
const LINE_SYSTEM: &str = "system";

/// What kind of log line a server message makes (see the `log_line` signal).
fn line_kind(message: &ServerMessage) -> &'static str {
    match message {
        ServerMessage::Chat(chat) if matches!(chat.channel, ChatChannel::Whisper { .. }) => {
            LINE_WHISPER
        }
        ServerMessage::Whispered { .. } => LINE_WHISPER,
        ServerMessage::Chat(_) => LINE_CHAT,
        ServerMessage::Welcome { .. }
        | ServerMessage::Error(_)
        | ServerMessage::Lobby(_)
        | ServerMessage::LeftLobby => LINE_SYSTEM,
        _ => LINE_GAME,
    }
}
