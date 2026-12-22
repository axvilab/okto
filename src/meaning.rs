//! The local model that turns a text into numbers, near each other when the texts mean the same: EmbeddingGemma 2.

use std::error::Error;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

use ort::environment::Environment;
use ort::session::Session;
use ort::value::Tensor;
use tokenizers::{EncodeOptions, Tokenizer};

use crate::account::Account;
use crate::memory::Memory;
use crate::settings::Settings;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

/// The first numbers say most of it: a third of the full 768 loses about one point in a hundred.
const LENGTH: usize = 256;
const FULL: usize = 768;
/// Tokens of a talk that are read: it says what it is about at its start.
const READ: usize = 256;
const THREADS: usize = 4;
/// How often new talks are looked for.
const PAUSE: Duration = Duration::from_secs(60);

pub struct Model {
    session: Session,
    tokenizer: Tokenizer,
}

impl Model {
    /// Where the model is, when it was downloaded. Without it the search goes by words alone.
    pub fn folder() -> Option<PathBuf> {
        let folder = Memory::path("personal").with_file_name("models/embeddinggemma-2");

        folder.join("model_q4.onnx").is_file().then_some(folder)
    }

    pub fn load(folder: &Path) -> Result<Self> {
        let tokenizer = tokenizers::from_file(folder.join("tokenizer.json"))
            .map_err(|error| error.to_string())?;
        let session = Session::builder(environment()?)?
            .with_intra_threads(THREADS)
            .map_err(|error| error.to_string())?
            // The room for one text is given back, not kept for the next
            .with_memory_pattern(false)
            .map_err(|error| error.to_string())?
            .with_execution_providers([ort::ep::CPU::default().with_arena_allocator(false).build()])
            .map_err(|error| error.to_string())?
            .commit_from_file(folder.join("model_q4.onnx"))?;

        Ok(Self { session, tokenizer })
    }

    pub fn question(&mut self, words: &str) -> Result<Vec<f32>> {
        self.numbers(format!("task: search result | query: {words}"))
    }

    pub fn talk(&mut self, asked: &str, said: &str) -> Result<Vec<f32>> {
        self.numbers(talk(asked, said))
    }

    fn numbers(&mut self, text: String) -> Result<Vec<f32>> {
        let tokens = self
            .tokenizer
            .encode(vec![text], &EncodeOptions::default())
            .wait();
        let tokens = tokens.map_err(|error| error.to_string())?;
        let ids: Vec<i64> = tokens[0]
            .ids()
            .iter()
            .take(READ)
            .map(|id| i64::from(*id))
            .collect();
        let length = ids.len();
        let outputs = self.session.run(ort::inputs![
            "input_ids" => Tensor::from_array(([1, length], ids))?,
            "attention_mask" => Tensor::from_array(([1, length], vec![1_i64; length]))?,
            "image_features" => nothing()?,
            "video_features" => nothing()?,
            "audio_features" => nothing()?,
        ])?;
        let (_, numbers) = outputs["sentence_embedding"].try_extract_tensor::<f32>()?;
        if numbers.len() != FULL {
            return Err("the model gave another count of numbers".into());
        }

        Ok(shortened(numbers))
    }
}

/// A process may have only one.
fn environment() -> Result<&'static Environment> {
    static ENVIRONMENT: OnceLock<std::result::Result<Environment, String>> = OnceLock::new();
    let environment = ENVIRONMENT.get_or_init(|| {
        ort::init()
            .with_name("okto")
            .build()
            .map_err(|error| error.to_string())
    });

    Ok(environment.as_ref().map_err(String::as_str)?)
}

/// The question names what the answer is about, the way the model was taught to read a document.
fn talk(asked: &str, said: &str) -> String {
    let start = |text: &str, letters: usize| {
        text.chars()
            .take(letters)
            .collect::<String>()
            .replace('\n', " ")
    };

    format!("title: {} | text: {}", start(asked, 200), start(said, 900))
}

/// Only text is read; the model still wants to be told there is no picture, film or sound.
fn nothing() -> Result<Tensor<f32>> {
    Ok(Tensor::from_array(([0_usize, 512], Vec::<f32>::new()))?)
}

/// The first numbers, made one long again, so that a product of two is their nearness.
fn shortened(numbers: &[f32]) -> Vec<f32> {
    let first = &numbers[..LENGTH];
    let length = first
        .iter()
        .map(|number| number * number)
        .sum::<f32>()
        .sqrt()
        .max(f32::EPSILON);

    first.iter().map(|number| number / length).collect()
}

/// Learns what was said, and what it means, beside the screen and as long as it is open.
pub fn learn_beside(accounts: Vec<Account>) {
    thread::spawn(move || {
        forget_the_old();
        // One Okto learns, however many are open
        let path = Memory::path("personal").with_file_name("learning.lock");
        let Ok(lock) = File::create(path) else {
            return;
        };
        if lock.try_lock().is_err() {
            return;
        }
        let mut read_to = None;
        loop {
            // What fails now is tried again in a while
            if let Ok(newest) = learn(&accounts, read_to) {
                read_to = newest;
            }
            thread::sleep(PAUSE);
        }
    });
}

/// `read_to` is the last message whose meaning is known. Gives the one it is known to now.
fn learn(accounts: &[Account], read_to: Option<i64>) -> Result<Option<i64>> {
    let mut memory = Memory::open(&Memory::path("personal"))?;
    memory.learn(accounts)?;
    let newest = memory.newest()?;
    let Some(folder) = Model::folder() else {
        return Ok(read_to);
    };
    if newest == read_to || is_on_battery() {
        return Ok(read_to);
    }

    Ok(if read(&memory, &folder)? {
        newest
    } else {
        read_to
    })
}

/// As the settings say; by themselves they forget nothing.
fn forget_the_old() {
    let moment = Settings::read(&Settings::path())
        .ok()
        .and_then(|settings| settings.forgets_before());
    if let Some(moment) = moment
        && let Ok(mut memory) = Memory::open(&Memory::path("personal"))
    {
        // Tried again the next time Okto is opened
        let _ = memory.forget_before(moment);
    }
}

/// Whether all of them were read: on battery it stops half way.
fn read(memory: &Memory, folder: &Path) -> Result<bool> {
    let talks = memory.unread_talks()?;
    if talks.is_empty() {
        return Ok(true);
    }
    let mut model = Model::load(folder)?;
    for talk in talks {
        if is_on_battery() {
            return Ok(false);
        }
        let start = Instant::now();
        let numbers = model.talk(&talk.asked, &talk.said)?;
        memory.keep_meaning(&talk, &numbers)?;
        // Rests longer than it works, so that a laptop stays cool
        thread::sleep(start.elapsed() * 3 / 2);
    }

    Ok(true)
}

fn is_on_battery() -> bool {
    let supplies = fs::read_dir("/sys/class/power_supply")
        .into_iter()
        .flatten()
        .flatten();
    let is = |path: PathBuf, value: &str| {
        fs::read_to_string(path).is_ok_and(|text| text.trim() == value)
    };

    supplies.into_iter().any(|supply| {
        is(supply.path().join("type"), "Mains") && is(supply.path().join("online"), "0")
    })
}

/// Turns questions into numbers beside the screen, so that typing never waits.
pub struct Asker {
    questions: Sender<String>,
    pub answers: Receiver<(String, Vec<f32>)>,
}

impl Asker {
    pub fn start() -> Option<Self> {
        let folder = Model::folder()?;
        let (questions, asked) = mpsc::channel::<String>();
        let (sender, answers) = mpsc::channel();
        thread::spawn(move || {
            let Ok(mut model) = Model::load(&folder) else {
                return;
            };
            while let Ok(question) = asked.recv() {
                // Only the last one typed matters
                let question = asked.try_iter().last().unwrap_or(question);
                let Ok(numbers) = model.question(&question) else {
                    continue;
                };
                if sender.send((question, numbers)).is_err() {
                    return;
                }
            }
        });

        Some(Self { questions, answers })
    }

    pub fn ask(&self, words: &str) {
        if words.trim().chars().count() > 2 {
            let _ = self.questions.send(words.to_owned());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{LENGTH, shortened, talk};

    #[test]
    fn a_talk_is_told_by_its_question_and_the_start_of_the_answer() {
        assert_eq!(
            talk("чому\nтак?", "бо\nтак"),
            "title: чому так? | text: бо так"
        );
        assert_eq!(
            talk("", &"я".repeat(2000))
                .chars()
                .filter(|letter| *letter == 'я')
                .count(),
            900
        );
    }

    #[test]
    fn shortened_numbers_are_one_long() {
        let numbers = shortened(&[2.0; 768]);
        assert_eq!(numbers.len(), LENGTH);
        assert!((numbers.iter().map(|number| number * number).sum::<f32>() - 1.0).abs() < 1e-5);
    }
}
