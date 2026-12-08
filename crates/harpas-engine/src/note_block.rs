//! Note blocks and the block events that play their notes (`NoteBlock`, `ServerLevel.blockEvent`).

use harpas_core::block::block_states;
use harpas_core::random::RandomSource;
use harpas_worldgen::shape_update::Direction;

use crate::block::BlockPos;
use crate::neighbor::{UPDATE_ALL, UPDATE_LIMIT, step};
use crate::place::{property, with};
use crate::player::{Output, PlayerState};
use crate::world::{ChunkState, World};

pub(crate) const NOTE_BLOCK: &str = "minecraft:note_block";

/// A block event waiting for the block events phase of the tick (`BlockEventData`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct BlockEvent {
    pos: BlockPos,
    block: &'static str,
    a: u8,
    b: u8,
}

/// The instruments of mob heads, which play when on top of a note block (`worksAboveNoteBlock`).
fn works_above(instrument: &str) -> bool {
    matches!(
        instrument,
        "zombie" | "skeleton" | "creeper" | "dragon" | "wither_skeleton" | "piglin" | "custom_head"
    )
}

impl World {
    /// `NoteBlock.setInstrument`: a head above sets the instrument, otherwise the block below.
    pub(crate) fn note_block_instrument(&self, pos: BlockPos, state: u32) -> u32 {
        let instrument = |direction| {
            self.block_state(step(pos, direction))
                .map_or("harp", |state| block_states().instrument(state))
        };
        let (above, below) = (instrument(Direction::Up), instrument(Direction::Down));
        let instrument = if works_above(above) {
            above
        } else if works_above(below) {
            "harp"
        } else {
            below
        };
        with(state, &[("instrument", instrument)])
    }

    /// `NoteBlock.neighborChanged`: a rising signal plays the note.
    pub(crate) fn note_block_neighbor_changed(&mut self, pos: BlockPos, state: u32) {
        let Some(signal) = self.has_signal(pos, true) else {
            return;
        };
        let signal = if signal { "true" } else { "false" };
        if property(state, "powered") == Some(signal) {
            return;
        }
        if signal == "true" {
            self.play_note(pos, state);
        }
        self.set_block(
            pos,
            with(state, &[("powered", signal)]),
            UPDATE_ALL,
            UPDATE_LIMIT,
        );
    }

    /// `NoteBlock.useWithoutItem`: raise the note by a semitone, wrapping after 24, and play it.
    pub(crate) fn tune_note_block(&mut self, pos: BlockPos, state: u32) {
        let note: u8 = property(state, "note").map_or(0, |note| note.parse().unwrap_or(0));
        let state = with(state, &[("note", &((note + 1) % 25).to_string())]);
        self.set_block(pos, state, UPDATE_ALL, UPDATE_LIMIT);
        self.play_note(pos, state);
    }

    /// `NoteBlock.playNote`: only a head instrument plays with a block above.
    pub(crate) fn play_note(&mut self, pos: BlockPos, state: u32) {
        let head = property(state, "instrument").is_some_and(works_above);
        let air_above = self
            .block_state(step(pos, Direction::Up))
            .is_none_or(|above| block_states().is_air(above));
        if head || air_above {
            self.block_event(BlockEvent {
                pos,
                block: NOTE_BLOCK,
                a: 0,
                b: 0,
            });
        }
    }

    /// `ServerLevel.blockEvent`: queue an event once.
    fn block_event(&mut self, event: BlockEvent) {
        if !self.block_events.contains(&event) {
            self.block_events.push_back(event);
        }
    }

    /// `ServerLevel.runBlockEvents`: run the queued events, including those they queue, and send each that
    /// the block accepts to the players within 64 blocks. Events in chunks that do not tick wait.
    pub(crate) fn run_block_events(&mut self, players: &[PlayerState]) {
        let mut waiting = Vec::new();
        while let Some(event) = self.block_events.pop_front() {
            let chunk = event.pos.chunk();
            if !self.wanted_set.contains(&chunk)
                || !matches!(self.chunk(chunk), Some(ChunkState::Loaded(_)))
            {
                waiting.push(event);
                continue;
            }
            let Some(state) = self.block_state(event.pos) else {
                continue;
            };
            if block_states().name(state) != Some(event.block)
                || !self.trigger_note_block(event.pos, state, players)
            {
                continue;
            }
            let block = block_states().block_id(state).unwrap_or_default();
            for player in players {
                if !player.disconnecting && crate::within(player, event.pos, 64.0) {
                    player.send(Output::BlockEvent {
                        position: event.pos,
                        block,
                        a: event.a,
                        b: event.b,
                    });
                }
            }
        }
        self.block_events.extend(waiting);
    }

    /// `NoteBlock.triggerEvent`: play the note to the players within 48 blocks.
    fn trigger_note_block(&mut self, pos: BlockPos, state: u32, players: &[PlayerState]) -> bool {
        let instrument = property(state, "instrument").unwrap_or("harp");
        // shortcut: a player head's custom sound needs its block entity; it plays nothing until heads are ported.
        if instrument == "custom_head" {
            return false;
        }
        let pitch = if works_above(instrument) {
            1.0
        } else {
            let note: i32 = property(state, "note").map_or(0, |note| note.parse().unwrap_or(0));
            2f64.powf(f64::from(note - 12) / 12.0) as f32
        };
        let seed = self.random.next_long();
        let center = [pos.x, pos.y, pos.z].map(|n| f64::from(n) + 0.5);
        for player in players {
            let p = &player.player.position;
            let distance = [p.x - center[0], p.y - center[1], p.z - center[2]];
            if !player.disconnecting && distance.iter().map(|d| d * d).sum::<f64>() < 48.0 * 48.0 {
                player.send(Output::NoteBlockSound {
                    position: pos,
                    instrument,
                    pitch,
                    seed,
                });
            }
        }
        true
    }
}
