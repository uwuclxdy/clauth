//! The program that a person wants to be run at an alert.

use std::{io, mem};

use crate::{
    platform::{Home, run_beside},
    store,
};

/// Runs the program of the setting `usage.alert_command`, where there is one.
pub(super) fn ring(home: &Home, say: &str) -> io::Result<()> {
    let command = store::alert_command(home).map_err(io::Error::other)?;
    let Some(command) = command.filter(|command| !command.trim().is_empty()) else {
        return Ok(());
    };
    // The command stays out of the log: it can hold a key.
    let words = words_of(&command, say).filter(|words| !words.is_empty());
    let words = words.ok_or(io::ErrorKind::InvalidInput)?;
    run_beside(&words[0], &words[1..])
}

/// Splits a command into its words as a shell does, and then puts the sentence in the place of each
/// `%s`: whatever signs are in it, it is one argument, and nothing of it is run. `None` for a quote
/// or a backslash with nothing behind it.
fn words_of(command: &str, say: &str) -> Option<Vec<String>> {
    let mut words = Vec::new();
    let mut word: Option<String> = None;
    let mut signs = command.chars();
    while let Some(sign) = signs.next() {
        match sign {
            ' ' | '\t' | '\n' => words.extend(mem::take(&mut word)),
            '#' if word.is_none() => {
                // A remark goes to the end of its line.
                signs.by_ref().find(|sign| *sign == '\n');
            }
            '\'' => {
                let word = word.get_or_insert_default();
                loop {
                    match signs.next()? {
                        '\'' => break,
                        sign => word.push(sign),
                    }
                }
            }
            '"' => {
                let word = word.get_or_insert_default();
                loop {
                    match signs.next()? {
                        '"' => break,
                        '\\' => match signs.next()? {
                            '\n' => {}
                            sign @ ('$' | '`' | '"' | '\\') => word.push(sign),
                            sign => word.extend(['\\', sign]),
                        },
                        sign => word.push(sign),
                    }
                }
            }
            '\\' => match signs.next()? {
                '\n' => {}
                sign => word.get_or_insert_default().push(sign),
            },
            sign => word.get_or_insert_default().push(sign),
        }
    }
    words.extend(word);
    Some(words.iter().map(|word| word.replace("%s", say)).collect())
}

#[cfg(test)]
mod tests;
