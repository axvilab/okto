![Okto: a purple octopus deep in the sea holds a talk or a terminal in each arm, starfish and small fish around it](docs/okto.jpg)

# Okto

A terminal home for your [Claude Code](https://claude.com/claude-code) talks. One octopus, an arm for each talk: it shows what waits for you, what is at work, and remembers everything that was said.

![A tour of Okto: the talks of the day, a look into one of them, a search through all of them, and the costs](docs/tour.gif)

## What it does

- **Shows who needs you.** Talks that ask something come first, with the question itself. The ones at work swim below as fish, their agents as starfish.
- **Claude Code inside.** Open a talk and the real Claude Code runs in the right half of the screen. `Ctrl+Z` leaves it, and it works on in the background.
- **Answers permissions from the list.** When a talk asks to run something, its own answers become buttons.
- **Remembers for ever.** Claude Code deletes old transcripts. Okto keeps the texts in a SQLite file on your machine, searches them, and can go on from a talk that is long gone.
- **Several accounts.** Each folder belongs to one, and plain `claude` picks the right one by itself. A talk can go on from another account when a limit is near.
- **Counts.** Hours by project, limits, tokens and what it would cost at API prices.
- **Keys, mouse, twelve languages.** Every action is a button with a hint, so there is nothing to learn by heart.

![Okto's search: every talk where the word was said, and the whole answer on the right](docs/search.png)

![Okto's cost screen: thirty days, tokens, projects, models and accounts](docs/cost.png)

The projects in the pictures are made up.

## Install

```sh
curl -fsSL https://raw.githubusercontent.com/axvilab/okto/main/install.sh | sh
```

It takes the build for your computer from the [releases](https://github.com/axvilab/okto/releases), compares its checksum and puts one file, `okto`, into `~/.local/bin`. `okto update` brings a newer version later; the talks go on meanwhile.

Okto needs [Claude Code](https://claude.com/claude-code) and one of these:

- Linux on x86-64 or ARM, as new as Ubuntu 24.04 or Debian 13;
- macOS on Apple silicon. This one is experimental: it is built and tested on GitHub's Macs only, so an [issue](https://github.com/axvilab/okto/issues) from a real one helps a lot.

With Rust installed you can build it yourself:

```sh
cargo install --git https://github.com/axvilab/okto
```

## Use

```sh
okto                    # the day: what waits, what works, what is done
okto new                # Claude Code in this folder, on the account you pick
okto recall swiss       # what was said about it, in every talk there was
okto claude             # Claude Code on the account the folder belongs to
okto update             # take the newest version
okto help
```

## Your data

Everything stays on your computer: the texts and the numbers in `~/.local/share/okto`, the settings in `~/.config/okto`, open to nobody but you. Okto sends nothing about you anywhere. Once a day it asks GitHub for the number of the newest version; the settings have a switch for it.

Okto is not made by Anthropic. Claude is their trademark.

## License

[MIT](LICENSE)
