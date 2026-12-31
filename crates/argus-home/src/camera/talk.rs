use super::{Fault, Result};
use crate::media::sound;
use serde::Deserialize;
use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Speech {
    pub(super) session: i64,
    pub(super) viewer: u64,
    pub(super) turn: u64,
    command: Command,
}

impl Speech {
    pub(crate) fn begins(&self) -> bool {
        matches!(self.command, Command::Begin)
    }
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Command {
    Begin,
    Audio {
        sequence: u64,
        packets: Vec<Vec<u8>>,
    },
    End,
}

struct Turn {
    viewer: u64,
    number: u64,
    received: Instant,
    next: u64,
    packets: VecDeque<Vec<u8>>,
}

#[derive(Default)]
pub(super) struct Speaker {
    ready: bool,
    turn: Option<Turn>,
}

impl Speaker {
    pub(super) fn enable(&mut self, ready: bool) {
        self.ready = ready;
        if !ready {
            self.turn = None;
        }
    }

    fn expire(&mut self, now: Instant) {
        if self.turn.as_ref().is_some_and(|t| {
            now.saturating_duration_since(t.received) >= Duration::from_millis(1200)
        }) {
            self.turn = None;
        }
    }

    pub(super) fn status(&mut self, viewer: u64, now: Instant) -> &'static str {
        self.expire(now);
        if !self.ready {
            "off"
        } else if self.turn.as_ref().is_some_and(|t| t.viewer != viewer) {
            "busy"
        } else {
            "ready"
        }
    }

    pub(super) fn leave(&mut self, viewer: u64) {
        if self.turn.as_ref().is_some_and(|t| t.viewer == viewer) {
            self.turn = None;
        }
    }

    pub(super) fn apply(&mut self, speech: Speech, now: Instant) -> Result<()> {
        self.expire(now);
        let Speech {
            viewer,
            turn,
            command,
            ..
        } = speech;
        if !self.ready || turn == 0 {
            return Err(Fault("talk_unavailable"));
        }
        if matches!(command, Command::Begin) {
            if self.turn.is_some() {
                return Err(Fault("talk_busy"));
            }
            self.turn = Some(Turn {
                viewer,
                number: turn,
                received: now,
                next: 0,
                packets: VecDeque::new(),
            });
            return Ok(());
        }
        let active = self
            .turn
            .as_mut()
            .filter(|t| t.viewer == viewer && t.number == turn)
            .ok_or(Fault("changed"))?;
        if let Command::Audio { sequence, packets } = command {
            if sequence != active.next
                || !(1..=6).contains(&packets.len())
                || packets
                    .iter()
                    .any(|p| p.len() > 512 || sound::duration(p) != Ok(960))
            {
                return Err(Fault("input"));
            }
            if active.packets.len() + packets.len() > 16 {
                self.turn = None;
                return Err(Fault("slow"));
            }
            active.next = active.next.checked_add(1).ok_or(Fault("input"))?;
            active.received = now;
            active.packets.extend(packets);
        } else {
            self.turn = None;
        }
        Ok(())
    }

    pub(super) fn active(&mut self, now: Instant) -> bool {
        self.expire(now);
        self.turn.as_ref().is_some_and(|t| t.next > 0)
    }

    pub(super) fn packet(&mut self, now: Instant) -> Option<Vec<u8>> {
        self.expire(now);
        self.turn.as_mut()?.packets.pop_front()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn microphone_is_exclusive_ordered_and_short_lived() -> Result<()> {
        let mut speaker = Speaker::default();
        let now = Instant::now();
        let request = |viewer, turn, command| Speech {
            session: 4,
            viewer,
            turn,
            command,
        };
        let batch = |n| Command::Audio {
            sequence: n,
            packets: vec![vec![0xf8, 0xff, 0xfe]; 3],
        };
        assert_eq!(
            speaker.apply(request(1, 2, Command::Begin), now),
            Err(Fault("talk_unavailable"))
        );
        speaker.enable(true);
        speaker.apply(request(1, 2, Command::Begin), now)?;
        assert!(!speaker.active(now));
        assert_eq!(speaker.status(3, now), "busy");
        assert_eq!(
            speaker.apply(request(3, 4, Command::Begin), now),
            Err(Fault("talk_busy"))
        );
        assert!(speaker.apply(request(3, 2, batch(0)), now).is_err());
        assert!(speaker.apply(request(1, 3, batch(0)), now).is_err());
        assert!(speaker.apply(request(1, 2, batch(1)), now).is_err());
        assert!(speaker.packet(now).is_none());
        speaker.apply(request(1, 2, batch(0)), now)?;
        assert!(speaker.active(now));
        assert_eq!(speaker.packet(now), Some(vec![0xf8, 0xff, 0xfe]));
        assert!(speaker.apply(request(1, 2, batch(0)), now).is_err());
        assert!(speaker.apply(request(3, 4, Command::End), now).is_err());
        speaker.apply(request(1, 2, Command::End), now)?;
        assert!(speaker.packet(now).is_none());
        speaker.apply(request(3, 4, Command::Begin), now)?;
        speaker.apply(request(3, 4, batch(0)), now)?;
        assert!(speaker.packet(now + Duration::from_millis(1201)).is_none());
        assert!(speaker.apply(request(3, 4, batch(1)), now).is_err());
        assert_eq!(speaker.status(1, now), "ready");
        Ok(())
    }
}
