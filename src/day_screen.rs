//! The screen Okto opens with: the talks on the left, the day or an open talk on the right.

use std::error::Error;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use ratatui::DefaultTerminal;
use ratatui::crossterm::event::KeyCode;

use crate::account::Account;
use crate::alive::{self, Alive};
use crate::day::{Day, Known};
use crate::day_view::{MENU, Place, Shown, draw_day};
use crate::input::{self, Input};
use crate::language::{Texts, named};
use crate::limits::Watch;
use crate::session::{Session, State, can_enter};
use crate::settings::Settings;
use crate::window::{Question, Window};
use crate::{
    ANSWER, BEAT, CALM, INTO_THE_WINDOW, Opened, PAGE, REFRESH, Sending, Stay, about, actions,
    answers, can_take, can_write, close, hand_over, is_chosen, is_of, is_wide, open, remember,
    stay, told_version, where_to_go_on,
};
use crate::{carry, claude, configure, confirm, copying, cost, limits, meaning, start, whose};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

pub fn show(
    terminal: &mut DefaultTerminal,
    accounts: Vec<Account>,
    settings: Settings,
) -> Result<()> {
    meaning::learn_beside(accounts.clone());
    let mut screen = DayScreen::new(accounts, settings)?;
    let started = Instant::now();
    let mut beat = 0;

    loop {
        screen.limits.look();
        screen.keep_in_range();
        let question = screen.bring_question(terminal)?;
        let actions = screen.actions(question.as_ref());
        screen.action = screen.action.min(actions.len().saturating_sub(1));
        screen.draw(terminal, &actions, beat)?;

        let input = screen.wait()?;
        beat = usize::try_from(started.elapsed().as_millis() / BEAT.as_millis())?;
        screen.hear_of_sent()?;
        if !screen.write(input)?
            && let Some(key) = screen.key_of(terminal, input, &actions)?
            && screen.act(terminal, key, question.as_ref())?
        {
            return Ok(());
        }
        screen.read()?;
    }
}

struct DayScreen {
    accounts: Vec<Account>,
    settings: Settings,
    limits: Watch,
    day: Day,
    /// The talk the arrows stand on, by its place in the list.
    picked: usize,
    place: Place,
    /// The button of the picked talk.
    action: usize,
    /// Said in place of the hint, until the next key.
    note: Option<String>,
    is_peeking: bool,
    /// What is being written to the picked talk.
    words: Option<String>,
    sending: Option<Sending>,
    /// Claude Code itself on the right, and whether the keys are his.
    window: Option<Window>,
    is_inside: bool,
    /// The talk whose question was brought to the right, so that it is tried once.
    asked_by: Option<String>,
    /// How far the day is scrolled.
    down: usize,
    /// A version newer than this one.
    newer: Option<String>,
    known: Arc<Mutex<Known>>,
    /// The day is being read beside the screen.
    reading: Option<Receiver<Option<Day>>>,
    /// None when it should be read again at once.
    read_at: Option<Instant>,
}

impl DayScreen {
    fn new(accounts: Vec<Account>, settings: Settings) -> Result<Self> {
        // The screen comes at once, the time of the day right after it
        let mut known = Known::default();
        let mut day = Day::read(&accounts, &mut known)?;
        settings.title(&mut day.sessions);

        Ok(Self {
            limits: Watch::start(limits::path(), &accounts),
            accounts,
            settings,
            day,
            picked: 0,
            place: Place::Talk,
            action: 0,
            note: None,
            is_peeking: false,
            words: None,
            sending: None,
            window: None,
            is_inside: false,
            asked_by: None,
            down: 0,
            newer: None,
            known: Arc::new(Mutex::new(known)),
            reading: None,
            read_at: None,
        })
    }

    fn texts(&self) -> &'static Texts {
        Texts::of(self.settings.language.as_deref())
    }

    fn chosen(&self) -> Option<&Session> {
        self.day.sessions.get(self.picked)
    }

    fn read_soon(&mut self) {
        self.read_at = None;
    }

    /// The list and the day get shorter by themselves.
    fn keep_in_range(&mut self) {
        if let Place::Project(at) = self.place {
            let last = self.day.worked.len().checked_sub(1);
            self.place = last.map_or(Place::Talk, |last| Place::Project(at.min(last)));
        }
        if self.day.sessions.is_empty() && self.place == Place::Talk {
            self.place = Place::New;
        }
    }

    /// What the chosen talk asks is brought to the right by itself, to be read whole before it is answered.
    fn bring_question(&mut self, terminal: &DefaultTerminal) -> Result<Option<Question>> {
        let asking = self.chosen().filter(|session| {
            session.state == State::Asking && session.is_background && self.place == Place::Talk
        });
        let Some(session) = asking else {
            self.asked_by = None;
            return Ok(None);
        };
        let (id, account) = (session.id.clone(), session.account.clone());
        let short = claude::short(session).to_owned();
        let is_there = |window: &Option<Window>| {
            window
                .as_ref()
                .is_some_and(|there| there.shows(&account.name, &short))
        };

        if self.asked_by.as_ref() != Some(&id)
            && !self.is_inside
            && self.words.is_none()
            && is_wide(terminal)?
        {
            self.asked_by = Some(id);
            if !is_there(&self.window) {
                close(self.window.take())?;
                self.window = Some(Window::open(&account, &short)?);
            }
        }

        Ok(self
            .window
            .as_ref()
            .filter(|_| is_there(&self.window))
            .and_then(Window::question))
    }

    /// The buttons of the chosen talk: the answers, while it asks.
    fn actions(&self, question: Option<&Question>) -> Vec<(String, KeyCode)> {
        let texts = self.texts();
        match (self.chosen(), question) {
            (None, _) => Vec::new(),
            (Some(_), Some(question)) => answers(question, texts),
            (Some(session), None) => actions(session, &self.day, self.accounts.len() > 1, texts),
        }
    }

    fn draw(
        &mut self,
        terminal: &mut DefaultTerminal,
        actions: &[(String, KeyCode)],
        beat: usize,
    ) -> Result<()> {
        let texts = self.texts();
        let limits: Vec<_> = self
            .accounts
            .iter()
            .filter_map(|account| {
                let limits = self.limits.known.get(&account.name)?;
                Some((account.clone(), limits.clone()))
            })
            .collect();
        let shown = Shown {
            picked: self.picked,
            place: self.place,
            action: self.action,
            actions,
            beat,
            note: self.note.as_deref(),
            is_peeking: self.is_peeking,
            words: self.words.as_deref(),
            window: self.window.as_ref(),
            is_inside: self.is_inside,
            newer: self.newer.as_deref(),
        };
        let (day, down) = (&self.day, &mut self.down);
        terminal.draw(|frame| draw_day(frame, day, &shown, down, &limits, texts))?;

        Ok(())
    }

    /// The next key or click, or nothing when it is time to draw again.
    fn wait(&mut self) -> Result<Option<Input>> {
        let beats = if self.day.is_working() { 1 } else { CALM };
        let time: Duration = BEAT * u32::try_from(beats)?;
        if self.window.as_mut().is_some_and(Window::is_over) {
            close(self.window.take())?;
            self.leave_window()?;
        }
        let Some(window) = self.window.as_mut().filter(|_| self.is_inside) else {
            return Ok(input::next(time)?);
        };

        match stay(window, time)? {
            Stay::Here => Ok(None),
            Stay::Left(input) => {
                window.focus(false)?;
                self.leave_window()?;
                Ok(input)
            }
        }
    }

    /// The keys are the list's again.
    fn leave_window(&mut self) -> Result<()> {
        if std::mem::take(&mut self.is_inside) {
            input::paste_whole(false)?;
            input::tell_keys_apart(false)?;
        }
        self.read_soon();

        Ok(())
    }

    /// Whether the words that were sent have come.
    fn hear_of_sent(&mut self) -> Result<()> {
        let told = self.sending.as_ref().map(|sending| sending.told.try_recv());
        let Some(Ok(is_told)) = told else {
            return Ok(());
        };
        let texts = self.texts();
        let sent = self.sending.take();
        self.note = Some(if is_told { texts.sent } else { texts.not_sent }.to_owned());
        let is_still_chosen = sent
            .as_ref()
            .is_some_and(|sent| is_chosen(&self.day, self.picked, &sent.to));
        if !is_told && self.words.is_none() && is_still_chosen {
            // Not lost: it stands in the field again
            self.words = sent.map(|sent| sent.words);
            input::paste_whole(true)?;
        }
        self.read_soon();

        Ok(())
    }

    /// While one writes, every key is a letter. False when nobody does, and the input means something else.
    fn write(&mut self, input: Option<Input>) -> Result<bool> {
        let (Some(words), Some(input)) = (&mut self.words, input) else {
            return Ok(false);
        };
        match input {
            Input::Paste => words.push_str(&input::pasted().replace('\r', "\n")),
            Input::Key(KeyCode::Char(letter)) => words.push(letter),
            Input::Key(KeyCode::Backspace) => drop(words.pop()),
            Input::Key(KeyCode::Esc) => {
                self.stop_writing()?;
                self.note = None;
            }
            Input::Key(KeyCode::Enter) if !words.trim().is_empty() && self.sending.is_none() => {
                let words = words.trim().to_owned();
                if let Some(session) = self.chosen() {
                    self.sending = Some(Sending::start(session, &words));
                    self.note = Some(self.texts().sending.to_owned());
                }
                self.stop_writing()?;
            }
            _ => {}
        }

        Ok(true)
    }

    fn stop_writing(&mut self) -> Result<()> {
        self.words = None;

        Ok(input::paste_whole(false)?)
    }

    /// What an input asks for, as a key. The arrows between the parts of the screen and the clicks on its rows are done
    /// here.
    fn key_of(
        &mut self,
        terminal: &mut DefaultTerminal,
        input: Option<Input>,
        actions: &[(String, KeyCode)],
    ) -> Result<Option<KeyCode>> {
        let is_narrow = !is_wide(terminal)?;
        let input = match (input, self.place) {
            (Some(Input::Key(KeyCode::Enter)), Place::Project(at)) => Some(Input::PickOther(at)),
            _ => input,
        };
        let key = match input {
            Some(Input::Key(key)) => self.walk(key, actions, is_narrow),
            Some(Input::Press(key)) => Some(key),
            // A click only chooses the talk: its buttons do the rest, so nothing starts by chance
            Some(Input::Pick(at)) => {
                (self.picked, self.place, self.action) = (at, Place::Talk, 0);
                self.note = None;
                None
            }
            Some(Input::PickOther(at)) => {
                self.look_at_project(terminal, at)?;
                None
            }
            Some(Input::Paste) | None => None,
        };
        let Some(key) = key else { return Ok(None) };

        self.note = None;
        // In one column the arrows bring the picked talk back in sight
        if is_narrow && matches!(key, KeyCode::Up | KeyCode::Down) {
            self.down = 0;
        }
        let key = match key {
            KeyCode::Char('.') => KeyCode::Char('/'),
            KeyCode::Char(letter) => KeyCode::Char(input::latin(letter)),
            key => key,
        };
        // A talk that was cut off can only be opened again or dropped: the rest has no button there, so no key either
        let is_cut = self.chosen().is_some_and(|session| session.is_cut);
        let is_hidden = matches!(key, KeyCode::Char('a' | 'e' | 'm' | 't' | 'v' | 'w' | 'y'));

        Ok((!is_cut || !is_hidden).then_some(key))
    }

    /// A project of the day tells what was said about it; without that, it leads to its last talk.
    fn look_at_project(&mut self, terminal: &mut DefaultTerminal, at: usize) -> Result<()> {
        self.note = None;
        if let Some(worked) = self.day.worked.get(at) {
            let opened = about(terminal, &self.accounts, worked, self.texts())?;
            self.show_opened(opened)?;
        }
        self.read_soon();

        Ok(())
    }

    /// The arrows go between the menu, the list, the buttons and the day. Gives the key when it means something else.
    fn walk(
        &mut self,
        key: KeyCode,
        actions: &[(String, KeyCode)],
        is_narrow: bool,
    ) -> Option<KeyCode> {
        let last_project = self.day.worked.len().checked_sub(1);
        let last_talk = self.day.sessions.len().saturating_sub(1);
        let to = match (key, self.place) {
            (KeyCode::Up, Place::Talk) if self.picked == 0 => Place::New,
            (KeyCode::Up, Place::New) => Place::Menu(0),
            (KeyCode::Up, Place::Menu(at)) => Place::Menu(at),
            (KeyCode::Up, Place::Project(0)) if is_narrow => Place::Talk,
            (KeyCode::Up, Place::Project(0)) => Place::Menu(0),
            (KeyCode::Up, Place::Project(at)) => Place::Project(at - 1),

            (KeyCode::Down | KeyCode::Enter, Place::Menu(0)) => Place::New,
            (KeyCode::Down, Place::Menu(_)) => Place::New,
            (KeyCode::Down, Place::New) => {
                (self.picked, self.action) = (0, 0);
                Place::Talk
            }
            // In one column the day stands under the talks
            (KeyCode::Down, Place::Talk)
                if is_narrow && self.picked >= last_talk && last_project.is_some() =>
            {
                Place::Project(0)
            }
            (KeyCode::Down, Place::Project(at)) => {
                Place::Project((at + 1).min(last_project.unwrap_or(0)))
            }

            (KeyCode::Left, Place::Menu(at)) => Place::Menu(at.saturating_sub(1)),
            (KeyCode::Left, Place::Project(_)) => Place::Talk,
            (KeyCode::Left, Place::Talk) => {
                self.action = self.action.saturating_sub(1);
                Place::Talk
            }
            (KeyCode::Right, Place::Menu(at)) => Place::Menu((at + 1).min(MENU.len() - 1)),
            (KeyCode::Right, Place::Talk) if self.action + 1 < actions.len() => {
                self.action += 1;
                Place::Talk
            }
            // Past the last button, and from the row of a new talk, the day is next
            (KeyCode::Right, Place::Talk | Place::New) if last_project.is_some() => {
                Place::Project(0)
            }
            (KeyCode::Right, Place::Talk | Place::New) => self.place,

            (KeyCode::Up | KeyCode::Down, Place::Talk) => {
                self.action = 0;
                return Some(key);
            }
            (KeyCode::Enter, Place::Menu(at)) => return Some(MENU[at]),
            (KeyCode::Enter, Place::New) => return Some(KeyCode::Char('n')),
            (KeyCode::Enter, Place::Talk) => {
                return Some(actions.get(self.action).map_or(key, |(_, key)| *key));
            }
            _ => return Some(key),
        };
        self.place = to;

        None
    }

    /// Does what a key means. True when Okto is left.
    fn act(
        &mut self,
        terminal: &mut DefaultTerminal,
        key: KeyCode,
        question: Option<&Question>,
    ) -> Result<bool> {
        let texts = self.texts();
        let last = self.day.sessions.len().saturating_sub(1);
        match key {
            KeyCode::Char('q') | KeyCode::Esc => {
                close(self.window.take())?;
                return Ok(true);
            }
            KeyCode::Up => self.picked = self.picked.saturating_sub(1),
            KeyCode::Down => self.picked = (self.picked + 1).min(last),
            KeyCode::PageUp => self.down = self.down.saturating_sub(PAGE),
            KeyCode::PageDown => self.down += PAGE,

            KeyCode::Char('n') => self.begin_talk(terminal)?,
            KeyCode::Char('/') => {
                let opened = remember(terminal, &self.accounts, String::new(), texts)?;
                self.show_opened(opened)?;
            }
            KeyCode::Char('c') => cost::show(terminal, &self.accounts, texts)?,
            KeyCode::Char('s') => {
                configure::show(terminal, &mut self.accounts, &mut self.settings)?
            }

            KeyCode::F(number @ ANSWER..) if number < ANSWER + 9 => {
                self.answer(question, usize::from(number - ANSWER))?
            }
            KeyCode::Char('v') => self.is_peeking = !self.is_peeking,
            KeyCode::Char('r') => self.open_cut_talks(),
            key => {
                // The rest is done with the chosen talk
                if let Some(session) = self.chosen().cloned() {
                    self.act_on(terminal, key, &session)?;
                }
            }
        }

        Ok(false)
    }

    fn act_on(
        &mut self,
        terminal: &mut DefaultTerminal,
        key: KeyCode,
        session: &Session,
    ) -> Result<()> {
        let texts = self.texts();
        match key {
            KeyCode::Enter | INTO_THE_WINDOW => {
                let opened = open(terminal, session, texts)?;
                self.show_opened(opened)?;
            }
            KeyCode::Char('w') if can_enter(session) => {
                if !claude::enter_apart(session)? {
                    self.note = Some(texts.no_terminal.to_owned());
                }
                self.read_soon();
            }
            KeyCode::Char('y') => {
                copying::show(terminal, session, texts)?;
                self.read_soon();
            }
            KeyCode::Char('m') => self.write_to(session)?,
            KeyCode::Char('e') => self.rename(terminal, session)?,
            KeyCode::Char('t') if can_take(session) => self.take_over(terminal, session)?,
            KeyCode::Char('a') if self.accounts.len() > 1 => {
                self.go_on_elsewhere(terminal, session)?
            }
            KeyCode::Char('x') if session.is_cut => {
                Alive::forget(&alive::path())?;
                self.read_soon();
            }
            KeyCode::Char('x') if session.is_background => self.stop(terminal, session)?,
            _ => {}
        }

        Ok(())
    }

    /// Shows an opened talk on the right, in place of the one that was there, and gives it the keys.
    fn show_opened(&mut self, opened: Opened) -> Result<()> {
        self.read_soon();
        self.note = None;
        let (account, short) = match opened {
            Opened::Nothing => return Ok(()),
            Opened::Refused(why) => {
                self.note = Some(why.to_owned());
                return Ok(());
            }
            Opened::Here(account, short) => (account, short),
        };
        let there = self.window.as_mut();
        if let Some(there) = there.filter(|there| there.shows(&account.name, &short)) {
            there.focus(true)?;
        } else {
            close(self.window.take())?;
            self.window = Some(Window::open(&account, &short)?);
        }
        input::paste_whole(true)?;
        input::tell_keys_apart(true)?;
        self.is_inside = true;

        Ok(())
    }

    fn begin_talk(&mut self, terminal: &mut DefaultTerminal) -> Result<()> {
        self.read_soon();
        let rules = self.settings.rules.as_deref().unwrap_or_default();
        let chosen = start::choose(
            terminal,
            &self.accounts,
            rules,
            &self.limits.known,
            String::new(),
            self.texts(),
        )?;
        let Some((account, folder)) = chosen else {
            return Ok(());
        };
        whose::keep(&folder, &account, &mut self.settings)?;
        let short = if is_wide(terminal)? {
            claude::begin(&account, &folder)?
        } else {
            None
        };
        if let Some(short) = short {
            self.show_opened(Opened::Here(account, short))?;
            self.place = Place::Talk;
        } else {
            hand_over(terminal, || claude::start(&account, &folder))?;
        }

        Ok(())
    }

    fn answer(&mut self, question: Option<&Question>, at: usize) -> Result<()> {
        if let (Some(question), Some(window)) = (question, &mut self.window) {
            let is_given = window.answer(question, at)?;
            self.note = (!is_given).then(|| self.texts().asks_other.to_owned());
            self.read_soon();
        }

        Ok(())
    }

    fn open_cut_talks(&mut self) {
        // One that can't be opened, such as with its folder gone, stays in the list
        let cut = self.day.sessions.iter().filter(|session| session.is_cut);
        let left = cut
            .filter(|session| !claude::raise(session).unwrap_or(false))
            .count();
        if left > 0 {
            self.note = Some(format!("{} · {left}", self.texts().cut));
        }
        self.read_soon();
    }

    fn write_to(&mut self, session: &Session) -> Result<()> {
        let there = self.window.as_ref().filter(|there| is_of(there, session));
        if let Some(there) = there {
            // It stands on the right already, with a field of its own
            let here = Opened::Here(there.account.clone(), there.short.clone());
            return self.show_opened(here);
        }
        if can_write(session) && self.sending.is_none() {
            (self.is_peeking, self.place) = (true, Place::Talk);
            self.words = Some(String::new());
            self.note = Some(self.texts().write_keys.to_owned());
            input::paste_whole(true)?;
        }

        Ok(())
    }

    fn rename(&mut self, terminal: &mut DefaultTerminal, session: &Session) -> Result<()> {
        let texts = self.texts();
        let now = session.title.clone().unwrap_or_default();
        let Some(name) = confirm::type_in(terminal, texts.name_talk, now, texts)? else {
            return Ok(());
        };
        // Without a name of the user's own it is called as Claude calls it
        if name.is_empty() {
            self.settings.titles.remove(&session.id);
        } else {
            self.settings.titles.insert(session.id.clone(), name);
        }
        self.settings.write(&Settings::path())?;
        self.settings.title(&mut self.day.sessions);
        self.read_soon();

        Ok(())
    }

    fn take_over(&mut self, terminal: &mut DefaultTerminal, session: &Session) -> Result<()> {
        let texts = self.texts();
        let (ask, about, yes) = (texts.ask_take_over, texts.about_take_over, texts.take_over);
        if !confirm::ask(terminal, ask, about, yes, texts)? {
            return Ok(());
        }
        self.read_soon();
        if !claude::take_over(session)? {
            self.note = Some(texts.not_taken.to_owned());
            return Ok(());
        }
        // It isn't in that window any more, whatever the list still says
        let session = Session {
            state: State::Closed,
            ..session.clone()
        };
        let opened = open(terminal, &session, texts)?;

        self.show_opened(opened)
    }

    fn go_on_elsewhere(&mut self, terminal: &mut DefaultTerminal, session: &Session) -> Result<()> {
        let texts = self.texts();
        if session.state == State::Working {
            self.note = Some(texts.at_work.to_owned());
            return Ok(());
        }
        let known = &self.limits.known;
        let Some(at) = where_to_go_on(terminal, &self.accounts, session, known, texts)? else {
            return Ok(());
        };
        // On its own account nothing is copied
        let carried = if self.accounts[at].name == session.account.name {
            None
        } else {
            carry::to(session, &self.accounts[at])?
        };
        let opened = open(terminal, carried.as_ref().unwrap_or(session), texts)?;

        self.show_opened(opened)
    }

    fn stop(&mut self, terminal: &mut DefaultTerminal, session: &Session) -> Result<()> {
        let texts = self.texts();
        // What Claude is doing would be lost; one that does nothing is stopped at once
        let is_sure = session.state != State::Working
            || confirm::ask(
                terminal,
                texts.ask_stop,
                texts.stop_again,
                &named(texts.stop),
                texts,
            )?;
        if is_sure {
            claude::stop(session)?;
            self.read_soon();
        }

        Ok(())
    }

    /// Reading takes a moment, so it goes on beside: what turns on the screen never stumbles.
    fn read(&mut self) -> Result<()> {
        let is_old = self.read_at.is_none_or(|at| at.elapsed() >= REFRESH);
        if self.reading.is_none() && is_old {
            self.newer = told_version(&self.settings);
            let (sender, coming) = mpsc::channel();
            let (accounts, known) = (self.accounts.clone(), Arc::clone(&self.known));
            thread::spawn(move || {
                let mut known = known.lock().unwrap_or_else(PoisonError::into_inner);
                // Nobody waits for it any more when the screen is closed
                let _ = sender.send(Day::read_whole(&accounts, &mut known).ok());
            });
            self.reading = Some(coming);
            self.read_at = Some(Instant::now());
        }
        match self.reading.as_ref().map(Receiver::try_recv) {
            None | Some(Err(TryRecvError::Empty)) => return Ok(()),
            Some(Ok(Some(day))) => self.take(day)?,
            Some(Ok(None) | Err(TryRecvError::Disconnected)) => {}
        }
        self.reading = None;

        Ok(())
    }

    /// The rows move as talks change; the arrows stay on the same one.
    fn take(&mut self, day: Day) -> Result<()> {
        let was = self
            .chosen()
            .map(|session| (session.id.clone(), session.account.name.clone()));
        self.day = day;
        self.settings.title(&mut self.day.sessions);

        let mut sessions = self.day.sessions.iter();
        // A new talk comes to the list with its first words; one stays on what one is in
        let inside = self.window.as_ref().filter(|_| self.is_inside);
        let inside =
            inside.and_then(|there| sessions.clone().position(|session| is_of(there, session)));
        let same = inside.or_else(|| {
            let (id, account) = was?;
            sessions.position(|session| session.id == id && session.account.name == account)
        });
        if same.is_none() {
            self.action = 0;
            // Never to another talk than the one it was meant for
            if self.words.is_some() {
                self.stop_writing()?;
                self.note = None;
            }
        }
        self.picked = same.unwrap_or(0);

        Ok(())
    }
}
