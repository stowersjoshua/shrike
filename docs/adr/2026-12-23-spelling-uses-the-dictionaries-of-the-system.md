# Spelling uses the dictionaries of the system

**Decision.** Spelling is checked with the Hunspell dictionaries that Fedora installs, read by the Rust crate
`spellbook`, on this computer only.

- **A crate `spelling` without GTK** finds the dictionaries, checks words, suggests others and learns new ones.
  Views ask for it through `model::Backend`, as for everything else that reads files or takes time. Loading a
  dictionary and suggesting words never happen on the main thread.
- **The language is that of the desktop.** With several, a word is right if one of them knows it. If there is no
  dictionary for any of them, nothing is marked. There is no list of languages to choose from.
- **Learned words go to `~/.config/enchant/<language>.dic`,** one word in a line, the list that GNOME's programs
  use as well. A word that was added there is known here. Lines are only added; the file is never written anew.
- **A mark is drawn, not written.** It is no part of the text, of its history or of what is saved.
- **The word at the cursor is left alone** while it is typed. Not checked at all: addresses, mentions, code, words
  with digits or underscores, words in capitals or with capitals inside, and names of people in the account.
- **The package recommends `hunspell-en-US`** and needs no other library.

**Why.** Nearly every desktop has these dictionaries already, so the check works without a setup and with the
words that the user has added elsewhere. `spellbook` is what the editor Helix uses.

**Not chosen.** `libspelling`, because it needs GtkSourceView's buffer, and our editor, titles and single lines have
others. The C library Enchant: its Rust bindings are unmaintained, and own ones would need unsafe code. Any
service on the network: what is written would leave the computer.

**Enforced by** the tests of the capability `spelling`, and by `cargo xtask check`, which refuses GTK and network
crates in `spelling`.
