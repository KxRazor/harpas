//! The state machine of one connection

use std::error::Error;
use std::fmt;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use harpas_protocol_java::codec::{self, DecodeError, Nbt};
use harpas_protocol_java::v26_1::{self, configuration, handshaking, login, play, status};
use md5::{Digest, Md5};

use crate::chat::{
    ChatAuthority, ChatEvent, ChatState, MessageError, VALIDATION_FAILED, valid_chat_input,
};
use crate::compression::{Compression, CompressionError};
use crate::crypto::{Encryption, ServerKey, ct_equal, server_hash};
use crate::frame::{FrameError, FrameReader, write_frame};
use crate::prepared::PreparedPlayPacket;
use crate::status::{ServerInfo, json_string};
use crate::{legacy, registries, void_world};

/// Oldest protocol vanilla tells to update the client rather than calling it incompatible: Java 1.16.5.
const OUTDATED_CLIENT_BELOW: i32 = 754;
/// How often the server sends Keep Alive, and how long the client has to answer it, as in vanilla.
const KEEPALIVE_INTERVAL: Duration = Duration::from_secs(15);
/// Time a connection has to reach Configuration, as vanilla's 600-tick login timeout. It also ends status pings
/// and handshakes sent a byte at a time.
const LOGIN_TIMEOUT: Duration = Duration::from_secs(30);
/// The data pack whose registry data the client must have: Harpas sends registry entries without their data.
const CORE_PACK: (&str, &str, &str) = ("minecraft", "core", v26_1::MINECRAFT_VERSION);
fn unix_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|time| i64::try_from(time.as_millis()).ok())
        .unwrap_or(0)
}

/// The connection states, in the order a connection goes through them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// The first packet, which names the next state.
    Handshaking,
    /// The server list ping.
    Status,
    /// Authentication, encryption and compression.
    Login,
    /// Registry data and the client's settings, before playing.
    Configuration,
    /// The game.
    Play,
    /// The connection is over; the caller sends what is left of the output and closes the socket.
    Closed,
}

/// Largest packet accepted in `state`, before and after decompression; the frame and decompression limits
/// still cap it. Each is well above what a vanilla client sends in that state.
fn packet_limit(state: State) -> usize {
    match state {
        // A handshake's address is at most 255 characters.
        State::Handshaking => 1024,
        State::Status => 256,
        // Login Plugin and Cookie Responses, as from proxies, are the largest.
        State::Login => 32 * 1024,
        // Plugin messages are at most 32,767 bytes in vanilla.
        State::Configuration => 64 * 1024,
        State::Play => usize::MAX,
        State::Closed => 0,
    }
}

/// Why a connection was closed without a message to the client.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectionError {
    /// The bytes were not a valid frame.
    Frame(FrameError),
    /// A packet could not be decoded in the state the connection was in.
    Decode {
        /// The connection's state.
        state: State,
        /// Why the packet is invalid.
        error: DecodeError,
    },
    /// A valid packet arrived when the server does not accept it, such as a second Login Start.
    UnexpectedPacket {
        /// The connection's state.
        state: State,
        /// Name of the packet's type.
        packet: &'static str,
    },
    /// A player name with characters vanilla does not allow.
    InvalidUsername(String),
    /// The client did not answer a Keep Alive in time, answered with another ID, or did not log in in time.
    TimedOut,
    /// A compressed frame was invalid.
    Compression(CompressionError),
    /// The Encryption Response did not decrypt to a shared secret and the verify token the server sent.
    EncryptionFailed,
}

impl fmt::Display for ConnectionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ConnectionError::Frame(e) => e.fmt(f),
            ConnectionError::Decode { state, error } => write!(f, "{state:?}: {error}"),
            ConnectionError::UnexpectedPacket { state, packet } => {
                write!(f, "{state:?}: unexpected {packet}")
            }
            ConnectionError::InvalidUsername(name) => write!(f, "invalid player name {name:?}"),
            ConnectionError::TimedOut => f.write_str("timed out"),
            ConnectionError::Compression(e) => e.fmt(f),
            ConnectionError::EncryptionFailed => f.write_str("invalid encryption response"),
        }
    }
}

impl Error for ConnectionError {}

/// The player of a connection, once Login succeeds.
#[derive(Debug, Clone, PartialEq)]
pub struct Player {
    /// The player's name.
    pub name: String,
    /// The player's UUID: Mojang's in online mode, derived from the name as vanilla does in offline mode.
    pub uuid: u128,
    /// Signed profile properties, such as the skin; none in offline mode.
    pub properties: Vec<login::ProfileProperty>,
}

/// Play input to apply on the logic thread, in the order it arrived on this connection.
#[derive(Debug, Clone, PartialEq)]
pub enum PlayEvent {
    /// An accepted Play packet. A signed command packet carries unverified argument signatures.
    Packet(Box<play::serverbound::Packet>),
    /// An accepted chat session or message.
    Chat(ChatEvent),
}

/// A request to Mojang's session server that the caller makes for the connection, off the logic thread:
/// `GET https://sessionserver.mojang.com/session/minecraft/hasJoined?username=<username>&serverId=<server_hash>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthRequest {
    /// The name the client logged in with.
    pub username: String,
    /// The login hash, which the client also sent to the session server when it joined.
    pub server_hash: String,
}

/// The answer to an [`AuthRequest`].
#[derive(Debug, Clone, PartialEq)]
pub enum AuthOutcome {
    /// The session server knows the join: the player's profile.
    Verified(Player),
    /// The session server answered that the player did not join through it.
    NotVerified,
    /// The session server could not be reached or gave no usable answer.
    Unavailable,
}

/// The server's answer for a player waiting at [`Connection::login_check`], once the player is authenticated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoginVerdict {
    /// The player logs in if fewer than `max-players` players are in Play, or regardless with
    /// `bypasses_player_limit`, as for operators with `bypassesPlayerLimit` in vanilla.
    Allow {
        /// Whether the player may log in when the server is full.
        bypasses_player_limit: bool,
    },
    /// Login Disconnect with this JSON text component, and the connection closes.
    Refuse(String),
}

/// Where a connection is in the Login state.
#[derive(Debug, Clone, PartialEq, Eq)]
enum LoginStep {
    /// Waiting for Login Start.
    Start,
    /// Encryption Request sent; waiting for the response.
    Encryption { username: String, token: [u8; 4] },
    /// Waiting for the caller to authenticate the player with Mojang.
    Authenticating,
    /// Waiting for the caller's [`LoginVerdict`] on the authenticated player.
    Checking,
    /// Login Success sent; waiting for Login Acknowledged.
    Success,
    /// Login Acknowledged; the connection is past Login.
    Done,
}

/// A Keep Alive the client has not answered yet.
#[derive(Debug, Clone, Copy)]
struct PendingKeepAlive {
    id: i64,
    sent: Instant,
}

/// One Java Edition connection, without I/O.
///
/// The caller passes every byte read from the socket to [`receive`](Self::receive), calls
/// [`tick`](Self::tick) regularly, writes what [`take_output`](Self::take_output) returns, and closes the socket
/// once the state is [`State::Closed`] and the output is written. A connection whose `receive` or `tick` fails
/// is closed.
#[derive(Debug)]
pub struct Connection {
    state: State,
    key: Arc<ServerKey>,
    frames: FrameReader,
    out: Vec<u8>,
    encryption: Option<Encryption>,
    compression: Option<Compression>,
    received_any: bool,
    opened: Option<Instant>,
    requires_admission: bool,
    awaiting_admission: bool,
    status_sent: bool,
    login: LoginStep,
    auth_request: Option<AuthRequest>,
    requires_login_check: bool,
    checking: Option<Player>,
    player: Option<Player>,
    next_keepalive: Option<Instant>,
    pending_keepalive: Option<PendingKeepAlive>,
    keepalive_counter: i64,
    entity_id: i32,
    entity_ids: Option<EntityIds>,
    play_input: Vec<PlayEvent>,
    chat: ChatState,
    client_view_distance: Option<u8>,
    server_view_distance: i32,
    view_distance: i32,
    center_chunk: (i32, i32),
    biome: i32,
    external_chunks: bool,
    defer_play_login: bool,
    spawn_info: Option<play::SpawnInfo>,
}

/// Where a connection gets its player's entity ID when it enters Play.
struct EntityIds(Box<dyn FnOnce() -> Option<i32> + Send>);

impl fmt::Debug for EntityIds {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("EntityIds")
    }
}

impl Connection {
    /// A connection that has received nothing yet. `key` is the server's RSA key, shared by every
    /// connection.
    pub fn new(key: Arc<ServerKey>) -> Self {
        Self::with_entity_id(key, 1)
    }

    /// A connection whose player gets its runtime entity ID from `ids` when it enters Play, so that a
    /// connection that never brings a player in, such as a server list ping, takes none. A source that has
    /// no ID left closes the connection.
    pub fn with_entity_ids(
        key: Arc<ServerKey>,
        ids: impl FnOnce() -> Option<i32> + Send + 'static,
    ) -> Self {
        let mut connection = Self::with_entity_id(key, 0);
        connection.entity_ids = Some(EntityIds(Box::new(ids)));
        connection
    }

    /// The runtime entity ID of the connection's player. With [`with_entity_ids`](Self::with_entity_ids) it
    /// is assigned when the connection enters Play.
    pub fn entity_id(&self) -> i32 {
        self.entity_id
    }

    /// A connection with the runtime entity ID assigned to its player.
    pub fn with_entity_id(key: Arc<ServerKey>, entity_id: i32) -> Self {
        Self {
            state: State::Handshaking,
            key,
            frames: FrameReader::default(),
            out: Vec::new(),
            encryption: None,
            compression: None,
            received_any: false,
            opened: None,
            requires_admission: false,
            awaiting_admission: false,
            status_sent: false,
            login: LoginStep::Start,
            auth_request: None,
            requires_login_check: false,
            checking: None,
            player: None,
            next_keepalive: None,
            pending_keepalive: None,
            keepalive_counter: 0,
            entity_id,
            entity_ids: None,
            play_input: Vec::new(),
            chat: ChatState::default(),
            client_view_distance: None,
            server_view_distance: 2,
            view_distance: 2,
            center_chunk: (0, 0),
            biome: 0,
            external_chunks: false,
            defer_play_login: false,
            spawn_info: None,
        }
    }

    /// The connection's state.
    pub fn state(&self) -> State {
        self.state
    }

    /// Whether the connection is over.
    pub fn is_closed(&self) -> bool {
        self.state == State::Closed
    }

    /// Lets the caller supply the player's saved mode before the initial Play packets.
    pub fn defer_play_login(&mut self) {
        self.defer_play_login = true;
    }

    /// Sends the initial Play packets and handles any buffered Play input.
    pub fn finish_play_login(
        &mut self,
        info: &ServerInfo,
        previous_game_mode: Option<play::GameMode>,
        flying: bool,
    ) -> Result<(), ConnectionError> {
        debug_assert_eq!(self.state, State::Play);
        debug_assert!(self.defer_play_login);
        self.defer_play_login = false;
        self.join(info, previous_game_mode, flying);
        let result = self.handle_frames(info);
        if result.is_err() {
            self.state = State::Closed;
        }
        result
    }

    /// The player, once Login succeeds.
    pub fn player(&self) -> Option<&Player> {
        self.player.as_ref()
    }

    /// Whether the connection is encrypted.
    pub fn is_encrypted(&self) -> bool {
        self.encryption.is_some()
    }

    /// The session server request the connection is waiting for, in online mode. The caller makes it and
    /// passes the answer to [`authenticated`](Self::authenticated).
    pub fn take_auth_request(&mut self) -> Option<AuthRequest> {
        self.auth_request.take()
    }

    /// Finishes Login with the session server's answer to the [`AuthRequest`].
    pub fn authenticated(&mut self, outcome: AuthOutcome, info: &ServerInfo) {
        if self.login != LoginStep::Authenticating || self.is_closed() {
            return;
        }
        match outcome {
            AuthOutcome::Verified(player) => self.finish_login(player, info),
            AuthOutcome::NotVerified => self.disconnect_login(&translate(
                "multiplayer.disconnect.unverified_username",
                &[],
            )),
            AuthOutcome::Unavailable => {
                self.disconnect_login(&translate("multiplayer.disconnect.authservers_down", &[]))
            }
        }
    }

    /// Makes an authenticated player wait at [`login_check`](Self::login_check) until the caller answers with
    /// [`checked`](Self::checked), so that bans, the whitelist and operators are checked before Login Success.
    /// Without it, every authenticated player is allowed if the server is not full.
    pub fn require_login_check(&mut self) {
        self.requires_login_check = true;
    }

    /// The authenticated player waiting for a [`LoginVerdict`], if any.
    pub fn login_check(&self) -> Option<&Player> {
        self.checking.as_ref()
    }

    /// Finishes Login for the player at [`login_check`](Self::login_check): Login Success, or Login Disconnect.
    /// Packets the client sent meanwhile, held until now, are then handled.
    pub fn checked(
        &mut self,
        verdict: LoginVerdict,
        info: &ServerInfo,
    ) -> Result<(), ConnectionError> {
        if self.login != LoginStep::Checking || self.is_closed() {
            return Ok(());
        }
        let Some(player) = self.checking.take() else {
            return Ok(());
        };
        match verdict {
            LoginVerdict::Allow {
                bypasses_player_limit,
            } => self.allow_login(player, bypasses_player_limit, info),
            LoginVerdict::Refuse(text) => self.disconnect_login(&text),
        }
        let result = self.handle_frames(info);
        if result.is_err() {
            self.state = State::Closed;
        }
        result
    }

    /// Bytes to send to the client, in order. Taking them empties the output.
    pub fn take_output(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.out)
    }

    /// Sets the certificate authorities used to verify online chat sessions.
    pub fn set_chat_authority(&mut self, authority: ChatAuthority) {
        self.chat.authority(authority);
    }

    /// Takes all player inputs in arrival order, including verified chat events.
    pub fn take_play_events(&mut self) -> Vec<PlayEvent> {
        std::mem::take(&mut self.play_input)
    }

    /// Sends a player message and records its signature for this client's acknowledgement window.
    pub fn send_player_chat(&mut self, mut packet: play::clientbound::PlayerChatMessage) {
        if self.state != State::Play {
            return;
        }
        match self.chat.outgoing(packet.signature) {
            Ok(Some(index)) => {
                packet.global_index = index;
                self.send_play(packet.into());
            }
            Ok(None) => {}
            Err(reason) => self.disconnect_play(reason),
        }
    }

    /// The client's requested view distance, if it sent its settings.
    pub fn client_view_distance(&self) -> Option<u8> {
        self.client_view_distance
    }

    /// Sends an engine-produced Play packet through this connection's compression and encryption.
    pub fn send_play_packet(&mut self, packet: play::clientbound::Packet) {
        if self.state == State::Play {
            self.send_play(packet);
        }
    }

    /// Sends damage without an attacker, using a name from the synchronized damage registry.
    pub fn send_environmental_damage(&mut self, entity_id: i32, source: &str) {
        self.send_damage(entity_id, source, 0);
    }

    /// Sends melee damage with the player as both the direct and causing entity.
    pub fn send_melee_damage(&mut self, entity_id: i32, attacker_id: i32) {
        self.send_damage(entity_id, "minecraft:player_attack", attacker_id + 1);
    }

    fn send_damage(&mut self, entity_id: i32, source: &str, attacker: i32) {
        let source_type = registries::entry_id("minecraft:damage_type", source)
            .expect("the damage type is synchronized");
        self.send_play_packet(
            play::clientbound::DamageEvent {
                entity_id,
                source_type,
                source_cause: attacker,
                source_direct: attacker,
                source_position: None,
            }
            .into(),
        );
    }

    /// Recreates the local player in the Overworld and starts loading the chunks at spawn.
    pub fn send_respawn(
        &mut self,
        game_mode: play::GameMode,
        previous_game_mode: Option<play::GameMode>,
        death_location: Option<play::BlockPos>,
        position: play::clientbound::SynchronizePlayerPosition,
    ) {
        let mut spawn = self
            .spawn_info
            .clone()
            .expect("Play Login set the spawn info");
        spawn.game_mode = game_mode;
        spawn.previous_game_mode = previous_game_mode.map_or(-1, |mode| game_mode_id(mode) as i8);
        spawn.death_location = death_location.map(|position| play::GlobalPos {
            dimension: spawn.dimension.clone(),
            position,
        });
        self.send_play_packet(
            play::clientbound::Respawn {
                spawn,
                data_kept: 0,
            }
            .into(),
        );
        self.send_game_mode_abilities(game_mode);
        let (x, z) = (position.x, position.z);
        self.send_play_packet(position.into());
        self.send_play_packet(
            play::clientbound::GameEvent {
                event: play::GameEventKind::StartWaitingForChunks,
                value: 0.0,
            }
            .into(),
        );
        let previous_center = self.center_chunk;
        self.update_view(x, z, None);
        if self.center_chunk == previous_center {
            self.send_chunk_center();
        }
    }

    /// Sends the standard player abilities for this game mode.
    pub fn send_game_mode_abilities(&mut self, game_mode: play::GameMode) {
        self.send_abilities(abilities(game_mode));
    }

    fn send_abilities(&mut self, flags: play::AbilityFlags) {
        self.send_play_packet(
            play::clientbound::PlayerAbilities {
                flags,
                flying_speed: 0.05,
                field_of_view_modifier: 0.1,
            }
            .into(),
        );
    }

    /// The negotiated compression threshold, or none when compression is disabled.
    pub fn compression_threshold(&self) -> Option<usize> {
        self.compression.as_ref().map(Compression::threshold)
    }

    /// Encodes, compresses and frames a packet once, without sending or encrypting it.
    /// The result can be cached for other connections using the same protocol and compression threshold.
    pub fn prepare_play_packet(&mut self, packet: play::clientbound::Packet) -> PreparedPlayPacket {
        PreparedPlayPacket {
            frame: self.prepare_frame(|buf| packet.encode(buf)),
            compression_threshold: self.compression_threshold(),
        }
    }

    /// Queues a prepared packet, encrypting it with this connection's own stream.
    /// Returns false without sending anything outside Play or if the compression threshold differs.
    pub fn send_prepared_play_packet(&mut self, packet: &PreparedPlayPacket) -> bool {
        if self.state != State::Play || self.compression_threshold() != packet.compression_threshold
        {
            return false;
        }
        self.send_frame(&packet.frame);
        true
    }

    /// Takes chunk contents from the engine instead of generating void chunks for the player's view.
    pub fn use_external_chunks(&mut self) {
        self.external_chunks = true;
    }

    /// Disconnects a player in Play with a text reason.
    pub fn disconnect_play(&mut self, reason: &str) {
        if self.state == State::Play {
            self.send_play(
                play::clientbound::Disconnect {
                    reason: Nbt::from(reason),
                }
                .into(),
            );
            self.state = State::Closed;
        }
    }

    /// Disconnects a player in Play with a reason the client translates, as vanilla's are.
    pub fn disconnect_play_translated(&mut self, key: &'static str) {
        if self.state == State::Play {
            self.send_play(
                play::clientbound::Disconnect {
                    reason: Nbt::Compound([("translate", key)].into_iter().collect()),
                }
                .into(),
            );
            self.state = State::Closed;
        }
    }

    /// Updates the chunk center and unloads columns outside the accepted view.
    pub fn update_view(&mut self, x: f64, z: f64, client_distance: Option<u8>) {
        if self.state != State::Play || !x.is_finite() || !z.is_finite() {
            return;
        }
        if let Some(distance) = client_distance {
            self.client_view_distance = Some(distance.clamp(2, 32));
        }
        let distance = self
            .client_view_distance
            .map_or(self.server_view_distance, |distance| {
                self.server_view_distance.min(i32::from(distance))
            });
        let center = (
            (x.clamp(-30_000_000.0, 30_000_000.0) / 16.0).floor() as i32,
            (z.clamp(-30_000_000.0, 30_000_000.0) / 16.0).floor() as i32,
        );
        if center == self.center_chunk && distance == self.view_distance {
            return;
        }
        let (old_x, old_z) = self.center_chunk;
        let old_distance = self.view_distance;
        self.center_chunk = center;
        self.view_distance = distance;
        self.send_chunk_center();
        let tracks =
            |center, distance, chunk| harpas_core::chunk::tracks_chunk(center, distance, chunk);
        // The tracked view reaches one chunk past the view distance.
        for chunk_x in old_x - old_distance - 1..=old_x + old_distance + 1 {
            for chunk_z in old_z - old_distance - 1..=old_z + old_distance + 1 {
                let chunk = (chunk_x, chunk_z);
                if tracks((old_x, old_z), old_distance, chunk) && !tracks(center, distance, chunk) {
                    self.send_play(
                        play::clientbound::UnloadChunk {
                            x: chunk_x,
                            z: chunk_z,
                        }
                        .into(),
                    );
                }
            }
        }
        if self.external_chunks {
            return;
        }
        let mut added = Vec::new();
        for chunk_x in center.0 - distance - 1..=center.0 + distance + 1 {
            for chunk_z in center.1 - distance - 1..=center.1 + distance + 1 {
                let chunk = (chunk_x, chunk_z);
                if tracks(center, distance, chunk) && !tracks((old_x, old_z), old_distance, chunk) {
                    added.push(chunk);
                }
            }
        }
        if !added.is_empty() {
            self.send_play(play::clientbound::ChunkBatchStart.into());
            for &(chunk_x, chunk_z) in &added {
                self.send_play(void_world::empty_chunk(chunk_x, chunk_z, self.biome).into());
            }
            self.send_play(
                play::clientbound::ChunkBatchFinished {
                    batch_size: added.len() as i32,
                }
                .into(),
            );
        }
    }

    /// Applies a new client view distance at the current chunk center.
    pub fn update_view_distance(&mut self, distance: u8) {
        let (x, z) = self.center_chunk;
        self.update_view(f64::from(x) * 16.0, f64::from(z) * 16.0, Some(distance));
    }

    fn send_chunk_center(&mut self) {
        let (x, z) = self.center_chunk;
        self.send_play(play::clientbound::SetCenterChunk { x, z }.into());
    }

    /// Makes a handshake that asks to log in wait for [`admit`](Self::admit) or [`refuse`](Self::refuse), so that
    /// the caller can limit login attempts before Login Start is read.
    pub fn require_admission(&mut self) {
        self.requires_admission = true;
    }

    /// Whether the connection waits for [`admit`](Self::admit) or [`refuse`](Self::refuse).
    pub fn awaits_admission(&self) -> bool {
        self.awaiting_admission
    }

    /// Lets a connection waiting for admission log in, handling the bytes it already sent.
    pub fn admit(&mut self, info: &ServerInfo) -> Result<(), ConnectionError> {
        if !self.awaiting_admission {
            return Ok(());
        }
        self.awaiting_admission = false;
        let result = self.handle_frames(info);
        if result.is_err() {
            self.state = State::Closed;
        }
        result
    }

    /// Refuses a connection waiting for admission with Login Disconnect and `text`, and closes it.
    pub fn refuse(&mut self, text: &str) {
        if self.awaiting_admission {
            self.awaiting_admission = false;
            self.disconnect_login(&format!(r#"{{"text":{}}}"#, json_string(text)));
        }
    }

    /// Handles bytes read from the socket. `info` is the server's current settings and list entry.
    pub fn receive(&mut self, bytes: &[u8], info: &ServerInfo) -> Result<(), ConnectionError> {
        if self.is_closed() {
            return Ok(());
        }
        match &mut self.encryption {
            Some(encryption) => {
                let mut bytes = bytes.to_vec();
                encryption.decrypt(&mut bytes);
                self.frames.push(&bytes);
            }
            None => self.frames.push(bytes),
        }
        if !self.received_any && !bytes.is_empty() {
            self.received_any = true;
            // The legacy ping can only be the first thing a connection sends, and comes in one read.
            if let Some(answer) = legacy::answer(self.frames.pending(), info) {
                self.out.extend_from_slice(&answer);
                self.state = State::Closed;
                return Ok(());
            }
        }
        let result = self.handle_frames(info);
        if result.is_err() {
            self.state = State::Closed;
        }
        result
    }

    /// Does the connection's timed work. Until Configuration, the connection fails 30 seconds after the first
    /// call, with vanilla's message in Login. In Configuration and Play, it sends Keep Alive every 15 seconds and
    /// fails if the client takes longer than that to answer.
    pub fn tick(&mut self, now: Instant) -> Result<(), ConnectionError> {
        let opened = *self.opened.get_or_insert(now);
        if matches!(
            self.state,
            State::Handshaking | State::Status | State::Login
        ) {
            if now.duration_since(opened) < LOGIN_TIMEOUT {
                return Ok(());
            }
            if self.state == State::Login {
                self.awaiting_admission = false;
                self.disconnect_login(&translate("multiplayer.disconnect.slow_login", &[]));
            }
            self.state = State::Closed;
            return Err(ConnectionError::TimedOut);
        }
        if !matches!(self.state, State::Configuration | State::Play)
            || (self.state == State::Play && self.defer_play_login)
        {
            return Ok(());
        }
        if let Some(pending) = self.pending_keepalive {
            if now.duration_since(pending.sent) >= KEEPALIVE_INTERVAL {
                self.state = State::Closed;
                return Err(ConnectionError::TimedOut);
            }
            return Ok(());
        }
        let due = *self.next_keepalive.get_or_insert(now + KEEPALIVE_INTERVAL);
        if now >= due {
            self.keepalive_counter += 1;
            let id = self.keepalive_counter;
            if self.state == State::Configuration {
                self.send_configuration(configuration::clientbound::KeepAlive { id }.into());
            } else {
                self.send_play(play::clientbound::KeepAlive { id }.into());
            }
            self.pending_keepalive = Some(PendingKeepAlive { id, sent: now });
            self.next_keepalive = Some(now + KEEPALIVE_INTERVAL);
        }
        Ok(())
    }

    fn keepalive_answered(&mut self, id: i64) -> Result<(), ConnectionError> {
        match self.pending_keepalive {
            Some(pending) if pending.id == id => {
                self.pending_keepalive = None;
                Ok(())
            }
            // Vanilla treats an answer to no Keep Alive, or to another one, as a timeout.
            _ => Err(ConnectionError::TimedOut),
        }
    }

    fn handle_frames(&mut self, info: &ServerInfo) -> Result<(), ConnectionError> {
        while !self.is_closed()
            && !self.awaiting_admission
            && self.login != LoginStep::Checking
            && !(self.state == State::Play && self.defer_play_login)
        {
            let limit = packet_limit(self.state);
            let Some(frame) = self
                .frames
                .next_frame_within(limit)
                .map_err(ConnectionError::Frame)?
            else {
                break;
            };
            let frame = match &mut self.compression {
                Some(compression) => compression
                    .decompress(&frame, limit)
                    .map_err(ConnectionError::Compression)?,
                None => frame,
            };
            let decode_error = |state, error| ConnectionError::Decode { state, error };
            match self.state {
                State::Handshaking => {
                    let packet = handshaking::serverbound::Packet::decode(&frame)
                        .map_err(|e| decode_error(State::Handshaking, e))?;
                    self.handshake(packet, info);
                }
                State::Status => {
                    let packet = status::serverbound::Packet::decode(&frame)
                        .map_err(|e| decode_error(State::Status, e))?;
                    self.status(packet, info)?;
                }
                State::Login => {
                    let packet = login::serverbound::Packet::decode(&frame)
                        .map_err(|e| decode_error(State::Login, e))?;
                    self.login(packet, info)?;
                }
                State::Configuration => {
                    let packet = configuration::serverbound::Packet::decode(&frame)
                        .map_err(|e| decode_error(State::Configuration, e))?;
                    self.configuration(packet, info)?;
                }
                State::Play => match play::serverbound::Packet::decode(&frame) {
                    Ok(packet) => self.play(packet, info)?,
                    // Play packets the schema does not have yet are ignored rather than fatal.
                    Err(DecodeError::UnknownPacket(_)) => {}
                    Err(e) => return Err(decode_error(State::Play, e)),
                },
                State::Closed => break,
            }
        }
        Ok(())
    }

    fn handshake(&mut self, packet: handshaking::serverbound::Packet, info: &ServerInfo) {
        let handshaking::serverbound::Packet::Handshake(handshake) = packet;
        match handshake.intent {
            handshaking::Intent::Status => self.state = State::Status,
            handshaking::Intent::Login | handshaking::Intent::Transfer => {
                self.state = State::Login;
                let transfer = handshake.intent == handshaking::Intent::Transfer;
                if transfer && !info.accepts_transfers {
                    self.disconnect_login(&translate(
                        "multiplayer.disconnect.transfers_disabled",
                        &[],
                    ));
                } else if handshake.protocol_version != v26_1::PROTOCOL {
                    let key = if handshake.protocol_version < OUTDATED_CLIENT_BELOW {
                        "multiplayer.disconnect.outdated_client"
                    } else {
                        "multiplayer.disconnect.incompatible"
                    };
                    self.disconnect_login(&translate(key, &[v26_1::MINECRAFT_VERSION]));
                } else if self.requires_admission {
                    self.awaiting_admission = true;
                }
            }
        }
    }

    fn status(
        &mut self,
        packet: status::serverbound::Packet,
        info: &ServerInfo,
    ) -> Result<(), ConnectionError> {
        match packet {
            status::serverbound::Packet::StatusRequest(_) if self.status_sent => {
                // Vanilla answers a status request only once per connection.
                return Err(ConnectionError::UnexpectedPacket {
                    state: State::Status,
                    packet: "StatusRequest",
                });
            }
            status::serverbound::Packet::StatusRequest(_) => {
                self.status_sent = true;
                let response: status::clientbound::Packet = status::clientbound::StatusResponse {
                    json: info.status_json(),
                }
                .into();
                self.send(|buf| response.encode(buf));
            }
            status::serverbound::Packet::PingRequest(ping) => {
                let pong: status::clientbound::Packet = status::clientbound::PongResponse {
                    timestamp: ping.timestamp,
                }
                .into();
                self.send(|buf| pong.encode(buf));
                self.state = State::Closed;
            }
        }
        Ok(())
    }

    fn login(
        &mut self,
        packet: login::serverbound::Packet,
        info: &ServerInfo,
    ) -> Result<(), ConnectionError> {
        let unexpected = |packet: &login::serverbound::Packet| ConnectionError::UnexpectedPacket {
            state: State::Login,
            packet: packet.name(),
        };
        match (packet, &self.login) {
            (login::serverbound::Packet::LoginStart(start), LoginStep::Start) => {
                if !valid_player_name(&start.name) {
                    return Err(ConnectionError::InvalidUsername(start.name));
                }
                if !info.online_mode {
                    let player = Player {
                        uuid: offline_uuid(&start.name),
                        name: start.name,
                        properties: Vec::new(),
                    };
                    self.finish_login(player, info);
                    return Ok(());
                }
                let mut token = [0; 4];
                getrandom::fill(&mut token).expect("the system random number generator works");
                let request: login::clientbound::Packet = login::clientbound::EncryptionRequest {
                    server_id: String::new(),
                    public_key: self.key.public_der().to_vec(),
                    verify_token: token.to_vec(),
                    should_authenticate: true,
                }
                .into();
                self.send(|buf| request.encode(buf));
                self.login = LoginStep::Encryption {
                    username: start.name,
                    token,
                };
                Ok(())
            }
            (
                login::serverbound::Packet::EncryptionResponse(response),
                LoginStep::Encryption { username, token },
            ) => {
                // Both are always decrypted, and a bad padding gives random bytes, so that every invalid
                // response fails here in the same way.
                let secret = self.key.decrypt::<16>(&response.shared_secret);
                let echoed = self.key.decrypt::<4>(&response.verify_token);
                let (Some(secret), Some(echoed)) = (secret, echoed) else {
                    return Err(ConnectionError::EncryptionFailed);
                };
                if !ct_equal(&echoed, token) {
                    return Err(ConnectionError::EncryptionFailed);
                }
                let username = username.clone();
                let mut encryption = Encryption::new(&secret);
                // Bytes the client sent after the response are already encrypted.
                encryption.decrypt(self.frames.pending_mut());
                self.encryption = Some(encryption);
                self.auth_request = Some(AuthRequest {
                    username,
                    server_hash: server_hash("", &secret, self.key.public_der()),
                });
                self.login = LoginStep::Authenticating;
                Ok(())
            }
            (login::serverbound::Packet::LoginAcknowledged(_), LoginStep::Success) => {
                self.login = LoginStep::Done;
                self.state = State::Configuration;
                self.start_configuration();
                Ok(())
            }
            (other, _) => Err(unexpected(&other)),
        }
    }

    /// Checks the authenticated player, or waits for the caller to check it.
    fn finish_login(&mut self, player: Player, info: &ServerInfo) {
        if self.requires_login_check {
            self.checking = Some(player);
            self.login = LoginStep::Checking;
        } else {
            self.allow_login(player, false, info);
        }
    }

    /// Sends Set Compression when compression is on, then Login Success.
    fn allow_login(&mut self, player: Player, bypasses_player_limit: bool, info: &ServerInfo) {
        // Vanilla counts the players in Play, after authentication and before compression starts, and checks
        // this last, after bans and the whitelist.
        if info.online_players >= info.max_players && !bypasses_player_limit {
            self.disconnect_login(&translate("multiplayer.disconnect.server_full", &[]));
            return;
        }
        if let Ok(threshold) = usize::try_from(info.compression_threshold) {
            let packet: login::clientbound::Packet = login::clientbound::SetCompression {
                threshold: info.compression_threshold,
            }
            .into();
            self.send(|buf| packet.encode(buf));
            self.compression = Some(Compression::new(threshold));
        }
        let success: login::clientbound::Packet = login::clientbound::LoginSuccess {
            uuid: player.uuid,
            username: player.name.clone(),
            properties: player.properties.clone(),
        }
        .into();
        self.send(|buf| success.encode(buf));
        self.player = Some(player);
        self.login = LoginStep::Success;
    }

    /// What vanilla sends when Configuration starts: the server's brand, the enabled features and the data
    /// packs it knows, which the client answers with the packs it has.
    fn start_configuration(&mut self) {
        let mut brand = Vec::new();
        codec::write_string(&mut brand, "Harpas");
        self.send_configuration(
            configuration::clientbound::PluginMessage {
                channel: "minecraft:brand".to_owned(),
                data: brand,
            }
            .into(),
        );
        self.send_configuration(
            configuration::clientbound::FeatureFlags {
                features: vec!["minecraft:vanilla".to_owned()],
            }
            .into(),
        );
        let (namespace, id, version) = CORE_PACK;
        self.send_configuration(
            configuration::clientbound::SelectKnownPacks {
                packs: vec![configuration::KnownPack {
                    namespace: namespace.to_owned(),
                    id: id.to_owned(),
                    version: version.to_owned(),
                }],
            }
            .into(),
        );
    }

    fn configuration(
        &mut self,
        packet: configuration::serverbound::Packet,
        info: &ServerInfo,
    ) -> Result<(), ConnectionError> {
        use configuration::serverbound::Packet;
        match packet {
            Packet::SelectKnownPacks(answer) => {
                let (namespace, id, version) = CORE_PACK;
                let has_core = answer
                    .packs
                    .iter()
                    .any(|p| p.namespace == namespace && p.id == id && p.version == version);
                if !has_core {
                    // Without the core pack, every registry entry would have to be sent with its data.
                    self.disconnect_configuration(&format!(
                        "Harpas needs the client's built-in {namespace}:{id} {version} data."
                    ));
                    return Ok(());
                }
                for registry in registries::registries() {
                    let entries = registry
                        .entries
                        .iter()
                        .map(|entry| configuration::RegistryEntry {
                            id: (*entry).to_owned(),
                            data: None,
                        })
                        .collect();
                    self.send_configuration(
                        configuration::clientbound::RegistryData {
                            registry: registry.id.to_owned(),
                            entries,
                        }
                        .into(),
                    );
                }
                let registries = info.tags.registries().to_vec();
                self.send_configuration(
                    configuration::clientbound::UpdateTags { registries }.into(),
                );
                self.send_configuration(configuration::clientbound::FinishConfiguration.into());
            }
            Packet::AcknowledgeFinishConfiguration(_) => {
                if let Some(EntityIds(next)) = self.entity_ids.take() {
                    let Some(entity_id) = next() else {
                        self.state = State::Closed;
                        return Ok(());
                    };
                    self.entity_id = entity_id;
                }
                self.state = State::Play;
                if !self.defer_play_login {
                    self.join(info, None, info.game_mode == play::GameMode::Spectator);
                }
            }
            Packet::KeepAlive(keepalive) => self.keepalive_answered(keepalive.id)?,
            Packet::ClientInformation(settings) => {
                self.client_view_distance = Some(settings.view_distance.clamp(2, 32) as u8);
                self.chat.enabled(matches!(
                    settings.chat_mode,
                    configuration::ChatMode::Enabled
                ));
            }
            // The client's brand and answers to things the server never sent are not used yet.
            Packet::PluginMessage(_)
            | Packet::Pong(_)
            | Packet::CookieResponse(_)
            | Packet::ResourcePackResponse(_)
            | Packet::CustomClickAction(_)
            | Packet::AcceptCodeOfConduct(_) => {}
        }
        Ok(())
    }

    /// Brings the player into Play.
    fn join(
        &mut self,
        info: &ServerInfo,
        previous_game_mode: Option<play::GameMode>,
        flying: bool,
    ) {
        let player = self.player.clone().expect("Login set the player");
        debug_assert_eq!(self.login, LoginStep::Done);
        let dimension_type =
            registries::entry_id("minecraft:dimension_type", "minecraft:overworld")
                .expect("the overworld dimension type is synchronized");
        let biome = registries::entry_id("minecraft:worldgen/biome", "minecraft:plains")
            .expect("the plains biome is synchronized");
        self.biome = biome;
        self.server_view_distance = info.view_distance.clamp(2, 32) as i32;
        let view_distance = self
            .client_view_distance
            .map_or(self.server_view_distance, |distance| {
                self.server_view_distance.min(i32::from(distance))
            });
        self.view_distance = view_distance;
        let simulation_distance = info.simulation_distance.clamp(2, 32) as i32;
        let spawn = play::SpawnInfo {
            dimension_type,
            dimension: "minecraft:overworld".to_owned(),
            hashed_seed: info.hashed_seed,
            game_mode: info.game_mode,
            previous_game_mode: previous_game_mode.map_or(-1, |mode| game_mode_id(mode) as i8),
            is_debug: false,
            is_flat: info.is_flat,
            death_location: None,
            portal_cooldown: 0,
            sea_level: if info.is_flat { -63 } else { 63 },
        };
        self.spawn_info = Some(spawn.clone());

        self.send_play(
            play::clientbound::Login {
                entity_id: self.entity_id,
                is_hardcore: false,
                dimensions: vec!["minecraft:overworld".to_owned()],
                max_players: info.max_players as i32,
                view_distance,
                simulation_distance,
                reduced_debug_info: false,
                enable_respawn_screen: true,
                do_limited_crafting: false,
                spawn,
                enforces_secure_chat: info.enforces_secure_chat,
            }
            .into(),
        );
        self.send_abilities(play::AbilityFlags {
            flying,
            ..abilities(info.game_mode)
        });
        self.send_play(
            play::clientbound::PlayerInfoUpdate {
                updates: play::PlayerInfoUpdates {
                    actions: play::PlayerInfoActions {
                        add_player: true,
                        update_game_mode: true,
                        update_listed: true,
                        update_latency: true,
                        update_list_order: true,
                        update_hat: true,
                        ..Default::default()
                    },
                    entries: vec![play::PlayerInfoEntry {
                        uuid: player.uuid,
                        name: player.name,
                        properties: player
                            .properties
                            .into_iter()
                            .map(|p| play::ProfileProperty {
                                name: p.name,
                                value: p.value,
                                signature: p.signature,
                            })
                            .collect(),
                        game_mode: game_mode_id(info.game_mode),
                        listed: true,
                        // With list order 2 before the hat, a client reading the two in the other order
                        // would find 2 where a boolean goes and disconnect: joining confirms the bit order.
                        list_order: 2,
                        show_hat: true,
                        ..Default::default()
                    }],
                },
            }
            .into(),
        );
        self.send_play(
            play::clientbound::SetDefaultSpawnPosition {
                position: play::GlobalPos {
                    dimension: "minecraft:overworld".to_owned(),
                    position: play::BlockPos {
                        x: info.spawn_position[0],
                        y: info.spawn_position[1],
                        z: info.spawn_position[2],
                    },
                },
                yaw: 0.0,
                pitch: 0.0,
            }
            .into(),
        );
        let [spawn_x, spawn_y, spawn_z] = info.spawn_position;
        let (x, y, z) = (
            f64::from(spawn_x) + 0.5,
            f64::from(spawn_y),
            f64::from(spawn_z) + 0.5,
        );
        self.send_play(
            play::clientbound::SynchronizePlayerPosition {
                teleport_id: 1,
                x,
                y,
                z,
                velocity_x: 0.0,
                velocity_y: 0.0,
                velocity_z: 0.0,
                yaw: 0.0,
                pitch: 0.0,
                relatives: play::TeleportFlags::default(),
            }
            .into(),
        );
        self.send_play(
            play::clientbound::GameEvent {
                event: play::GameEventKind::StartWaitingForChunks,
                value: 0.0,
            }
            .into(),
        );
        // The client keeps only the chunks around its center, so the center is the spawn's chunk from the start:
        // the player does not move, and so does not correct it, until the chunk it stands in has arrived.
        let center = (spawn_x.div_euclid(16), spawn_z.div_euclid(16));
        self.center_chunk = center;
        self.send_chunk_center();
        if self.external_chunks {
            return;
        }
        self.send_play(play::clientbound::ChunkBatchStart.into());
        let mut count = 0;
        for chunk_x in center.0 - view_distance - 1..=center.0 + view_distance + 1 {
            for chunk_z in center.1 - view_distance - 1..=center.1 + view_distance + 1 {
                if harpas_core::chunk::tracks_chunk(center, view_distance, (chunk_x, chunk_z)) {
                    self.send_play(void_world::empty_chunk(chunk_x, chunk_z, biome).into());
                    count += 1;
                }
            }
        }
        self.send_play(play::clientbound::ChunkBatchFinished { batch_size: count }.into());
    }

    fn play(
        &mut self,
        packet: play::serverbound::Packet,
        info: &ServerInfo,
    ) -> Result<(), ConnectionError> {
        use play::serverbound::Packet;
        match packet {
            Packet::KeepAlive(keepalive) => self.keepalive_answered(keepalive.id)?,
            Packet::PlayerSession(session) if info.online_mode => {
                let uuid = self.player.as_ref().expect("Play has a player").uuid;
                if let Err(reason) = self.chat.session(uuid, session, unix_millis()) {
                    self.disconnect_play_translated(reason);
                }
            }
            Packet::ChatMessage(message) => {
                let uuid = self.player.as_ref().expect("Play has a player").uuid;
                if let Err(error) = self.chat.message(
                    uuid,
                    message,
                    info.online_mode,
                    info.online_mode && info.enforces_secure_chat,
                    unix_millis(),
                ) {
                    // The refusals are red system messages, as in vanilla.
                    let refusal = |content: (&'static str, &'static str)| {
                        play::clientbound::SystemChatMessage {
                            content: Nbt::Compound(
                                [content, ("color", "red")].into_iter().collect(),
                            ),
                            overlay: false,
                        }
                        .into()
                    };
                    match error {
                        MessageError::Fatal(reason) => self.disconnect_play_translated(reason),
                        MessageError::Refused(reason) => {
                            self.send_play(refusal(("translate", reason)));
                        }
                        MessageError::IllegalCharacters => self.disconnect_play_translated(
                            "multiplayer.disconnect.illegal_characters",
                        ),
                        MessageError::ChatDisabled => {
                            self.send_play(refusal(("translate", "chat.disabled.options")));
                        }
                    }
                }
            }
            Packet::MessageAcknowledgment(ack) => {
                if let Err(reason) = self.chat.offset(ack.offset) {
                    self.disconnect_play_translated(reason);
                }
            }
            Packet::SignedChatCommand(ref command) if !valid_chat_input(&command.command) => {
                self.disconnect_play_translated("multiplayer.disconnect.illegal_characters");
            }
            Packet::SignedChatCommand(ref command) => match self.chat.command(command) {
                Err(VALIDATION_FAILED) => self.disconnect_play_translated(VALIDATION_FAILED),
                Err(reason) => self.disconnect_play(reason),
                Ok(()) => self.play_input.push(PlayEvent::Packet(Box::new(packet))),
            },
            Packet::ChatCommand(ref command) if !valid_chat_input(&command.command) => {
                self.disconnect_play_translated("multiplayer.disconnect.illegal_characters");
            }
            Packet::ClientInformation(ref settings) => {
                self.chat
                    .enabled(matches!(settings.chat_mode, play::ChatMode::Enabled));
                self.play_input.push(PlayEvent::Packet(Box::new(packet)));
            }
            Packet::ConfirmTeleportation(_)
            | Packet::ClientStatus(_)
            | Packet::ChunkBatchReceived(_)
            | Packet::SetPlayerPosition(_)
            | Packet::SetPlayerPositionAndRotation(_)
            | Packet::SetPlayerRotation(_)
            | Packet::SetPlayerMovementFlags(_)
            | Packet::PlayerAction(_)
            | Packet::PlayerInput(_)
            | Packet::PlayerCommand(_)
            | Packet::SetCreativeModeSlot(_)
            | Packet::SetHeldItem(_)
            | Packet::Attack(_)
            | Packet::UseItem(_)
            | Packet::UseItemOn(_)
            | Packet::ClickContainer(_)
            | Packet::CloseContainer(_)
            | Packet::ChatCommand(_)
            | Packet::CommandSuggestionsRequest(_)
            | Packet::PlayerAbilities(_) => {
                self.play_input.push(PlayEvent::Packet(Box::new(packet)))
            }
            _ => {}
        }
        self.play_input
            .extend(self.chat.take_events().into_iter().map(PlayEvent::Chat));
        Ok(())
    }

    /// Frames the packet `encode` writes, compressing and encrypting it when they are on, and queues it.
    fn send(&mut self, encode: impl FnOnce(&mut Vec<u8>)) {
        let frame = self.prepare_frame(encode);
        self.send_frame(&frame);
    }

    fn prepare_frame(&mut self, encode: impl FnOnce(&mut Vec<u8>)) -> Vec<u8> {
        let mut frame = Vec::new();
        match &mut self.compression {
            Some(compression) => {
                let mut packet = Vec::new();
                encode(&mut packet);
                let body = compression.compress(&packet);
                write_frame(&mut frame, |buf| buf.extend_from_slice(&body));
            }
            None => write_frame(&mut frame, encode),
        }
        frame
    }

    fn send_frame(&mut self, frame: &[u8]) {
        let start = self.out.len();
        self.out.extend_from_slice(frame);
        if let Some(encryption) = &mut self.encryption {
            encryption.encrypt(&mut self.out[start..]);
        }
    }

    fn send_configuration(&mut self, packet: configuration::clientbound::Packet) {
        self.send(|buf| packet.encode(buf));
    }

    fn send_play(&mut self, packet: play::clientbound::Packet) {
        self.send(|buf| packet.encode(buf));
    }

    /// Sends Login Disconnect with `reason`, a text component as JSON, and closes the connection.
    fn disconnect_login(&mut self, reason: &str) {
        let packet: login::clientbound::Packet = login::clientbound::LoginDisconnect {
            reason: reason.to_owned(),
        }
        .into();
        self.send(|buf| packet.encode(buf));
        self.state = State::Closed;
    }

    /// Sends the Configuration Disconnect with `text` and closes the connection.
    fn disconnect_configuration(&mut self, text: &str) {
        self.send_configuration(
            configuration::clientbound::Disconnect {
                reason: Nbt::from(text),
            }
            .into(),
        );
        self.state = State::Closed;
    }
}

/// Whether vanilla accepts `name`: no spaces or control characters, and nothing past ASCII.
fn valid_player_name(name: &str) -> bool {
    !name.is_empty() && name.chars().all(|c| c > ' ' && c < '\u{7f}')
}

/// The UUID vanilla gives a player in offline mode: a version 3 UUID of `OfflinePlayer:<name>`.
pub fn offline_uuid(name: &str) -> u128 {
    let mut bytes: [u8; 16] = Md5::digest(format!("OfflinePlayer:{name}")).into();
    bytes[6] = (bytes[6] & 0x0f) | 0x30;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    u128::from_be_bytes(bytes)
}

fn abilities(game_mode: play::GameMode) -> play::AbilityFlags {
    use play::GameMode::*;
    play::AbilityFlags {
        invulnerable: matches!(game_mode, Creative | Spectator),
        flying: game_mode == Spectator,
        may_fly: matches!(game_mode, Creative | Spectator),
        instant_build: game_mode == Creative,
    }
}

fn game_mode_id(game_mode: play::GameMode) -> i32 {
    match game_mode {
        play::GameMode::Survival => 0,
        play::GameMode::Creative => 1,
        play::GameMode::Adventure => 2,
        play::GameMode::Spectator => 3,
    }
}

/// A translatable text component as JSON.
fn translate(key: &str, with: &[&str]) -> String {
    if with.is_empty() {
        return format!(r#"{{"translate":{}}}"#, json_string(key));
    }
    let with: Vec<_> = with.iter().map(|arg| json_string(arg)).collect();
    format!(
        r#"{{"translate":{},"with":[{}]}}"#,
        json_string(key),
        with.join(",")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn play_connection(threshold: Option<usize>) -> Connection {
        static KEY: std::sync::OnceLock<Arc<ServerKey>> = std::sync::OnceLock::new();
        let mut connection = Connection::new(Arc::clone(
            KEY.get_or_init(|| Arc::new(ServerKey::generate())),
        ));
        connection.state = State::Play;
        connection.compression = threshold.map(Compression::new);
        connection
    }

    #[test]
    fn prepared_chunks_match_normal_sends_with_each_compression_and_cipher_stream() {
        let chunk: play::clientbound::Packet = void_world::empty_chunk(-7, 12, 1).into();
        for threshold in [None, Some(0), Some(256), Some(usize::MAX)] {
            let mut source = play_connection(threshold);
            let prepared = source.prepare_play_packet(chunk.clone());
            assert!(source.take_output().is_empty());
            for secret in [[1; 16], [2; 16]] {
                let mut connection = play_connection(threshold);
                connection.encryption = Some(Encryption::new(&secret));
                let mut reference = play_connection(threshold);
                // Different prefixes put the viewers at different positions in their cipher streams.
                for _ in 0..secret[0] {
                    connection.send_play_packet(play::clientbound::ChunkBatchStart.into());
                    reference.send_play_packet(play::clientbound::ChunkBatchStart.into());
                }
                for _ in 0..2 {
                    assert!(connection.send_prepared_play_packet(&prepared));
                    reference.send_play_packet(chunk.clone());
                }
                let end: play::clientbound::Packet =
                    play::clientbound::ChunkBatchFinished { batch_size: 2 }.into();
                connection.send_play_packet(end.clone());
                reference.send_play_packet(end);
                let mut wire = connection.take_output();
                Encryption::new(&secret).decrypt(&mut wire);
                assert_eq!(wire, reference.take_output(), "threshold {threshold:?}");
            }
            // Preparing and encrypting for viewers never changes the cached plaintext frame.
            assert!(source.send_prepared_play_packet(&prepared));
            assert_eq!(source.take_output(), prepared.frame);
        }
    }

    #[test]
    fn prepared_packets_refuse_other_compression_settings_and_non_play_states() {
        for source in [None, Some(0), Some(256), Some(4096)] {
            let packet = play_connection(source)
                .prepare_play_packet(play::clientbound::ChunkBatchStart.into());
            for target in [None, Some(0), Some(256), Some(4096)] {
                let mut connection = play_connection(target);
                assert_eq!(
                    connection.send_prepared_play_packet(&packet),
                    source == target
                );
                assert_eq!(connection.take_output().is_empty(), source != target);
            }
            let mut connection = play_connection(source);
            for state in [
                State::Handshaking,
                State::Status,
                State::Login,
                State::Configuration,
                State::Closed,
            ] {
                connection.state = state;
                assert!(!connection.send_prepared_play_packet(&packet));
                assert!(connection.take_output().is_empty());
            }
        }
    }

    #[test]
    fn offline_uuids_match_vanilla() {
        // Offline UUIDs as vanilla and Paper derive them.
        assert_eq!(
            offline_uuid("Notch"),
            0xb50ad385_829d_3141_a216_7e7d7539ba7f
        );
    }

    #[test]
    fn player_names_follow_vanilla() {
        assert!(valid_player_name("Steve_01"));
        assert!(!valid_player_name("two words"));
        assert!(!valid_player_name("ñandú"));
        assert!(!valid_player_name(""));
    }
}
