/// The answer of the new-client update check for its game and channel, dropped when a newer check or a channel switch starts before it arrives.
#[derive(Clone, Debug)]
pub struct ClientUpdateCheck<T> {
    generation: u64,
    answer: Option<(crate::game::detect::Game, crate::settings::json::Channel, T)>,
    in_flight: bool,
    failed: bool,
    /// The game and channel whose pointer only a newer launcher reads, which blocks online Play.
    newer_launcher: Option<(crate::game::detect::Game, crate::settings::json::Channel)>,
    /// A Play click came while the check ran and waits for its answer.
    play_waiting: bool,
}

/// Why a new-client update check gave no answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CheckFailure {
    /// The channel could not be read. Play stays allowed.
    Failed,
    /// The channel pointer has a format only a newer launcher reads.
    NewerLauncher,
}

/// What follows a new-client update check (see [`ClientUpdateCheck::next`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClientNext {
    Nothing,
    /// Start the game for the click that waited.
    Launch,
    /// Install the update found, and start the game after it for a click that waited.
    Install {
        then_play: bool,
    },
}

impl<T> Default for ClientUpdateCheck<T> {
    fn default() -> Self {
        Self {
            generation: 0,
            answer: None,
            in_flight: false,
            failed: false,
            newer_launcher: None,
            play_waiting: false,
        }
    }
}

impl<T> ClientUpdateCheck<T> {
    /// A check starts: returns the generation its answer must carry.
    pub fn start(&mut self) -> u64 {
        self.generation += 1;
        self.in_flight = true;
        self.generation
    }

    /// `Err` is a failed check: the update found before stays offered.
    pub fn finish(
        &mut self,
        generation: u64,
        game: crate::game::detect::Game,
        channel: crate::settings::json::Channel,
        answer: Result<Option<T>, CheckFailure>,
    ) {
        if generation != self.generation {
            return;
        }
        self.in_flight = false;
        match answer {
            Ok(answer) => {
                self.failed = false;
                self.newer_launcher = None;
                self.answer = answer.map(|answer| (game, channel, answer));
            }
            Err(CheckFailure::Failed) => self.failed = true,
            Err(CheckFailure::NewerLauncher) => {
                self.failed = false;
                self.newer_launcher = Some((game, channel));
                self.answer = None;
            }
        }
    }

    /// The click that waits keeps waiting, its time budget still runs.
    pub fn clear(&mut self) {
        self.generation += 1;
        self.answer = None;
        self.in_flight = false;
        self.failed = false;
        self.newer_launcher = None;
    }

    pub fn checking(&self) -> bool {
        self.in_flight
    }

    pub fn failed(&self) -> bool {
        self.failed
    }

    pub fn newer_launcher(
        &self,
        game: crate::game::detect::Game,
        channel: crate::settings::json::Channel,
    ) -> bool {
        self.newer_launcher == Some((game, channel))
    }

    pub fn waiting(&self) -> bool {
        self.play_waiting
    }

    /// A Play click: `true` when it must wait for the running check.
    pub fn press_play(&mut self) -> bool {
        self.play_waiting |= self.in_flight;
        self.play_waiting
    }

    /// The time budget of a waiting click ran out: `true` when one waited.
    pub fn give_up_waiting(&mut self) -> bool {
        std::mem::take(&mut self.play_waiting)
    }

    /// After a check, a found update installs by itself when `auto_update` and `can_install` allow it, and a waiting click starts the game after that, offline on a channel that needs a newer launcher.
    pub fn next(
        &mut self,
        game: crate::game::detect::Game,
        channel: crate::settings::json::Channel,
        auto_update: bool,
        can_install: bool,
    ) -> ClientNext {
        if self.in_flight {
            return ClientNext::Nothing;
        }
        let then_play = std::mem::take(&mut self.play_waiting);
        if auto_update && can_install && self.get(game, channel).is_some() {
            ClientNext::Install { then_play }
        } else if then_play {
            ClientNext::Launch
        } else {
            ClientNext::Nothing
        }
    }

    pub fn get(
        &self,
        game: crate::game::detect::Game,
        channel: crate::settings::json::Channel,
    ) -> Option<&T> {
        self.answer
            .as_ref()
            .filter(|(g, c, _)| *g == game && *c == channel)
            .map(|(_, _, answer)| answer)
    }
}
