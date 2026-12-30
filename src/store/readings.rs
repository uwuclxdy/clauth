//! The readings that a status line left in `state/readings` because no engine took them.

use std::path::Path;

use super::Error;
use crate::{
    platform::{Home, head, names_in, remove},
    types::private::Reading,
};

/// A reading is a few hundred bytes. What is far larger is none.
const LARGEST: u64 = 16 * 1024;

/// Every reading that lies there. A file that is none is taken away.
pub fn take_readings(home: &Home) -> Result<Vec<Reading>, Error> {
    let folder = home.readings();
    let mut readings = Vec::new();
    for name in names_in(&folder).map_err(Error::io(&folder))? {
        let Some(session) = name.strip_suffix(".json") else {
            continue;
        };
        let Some(file) = home.reading_of(session) else {
            continue;
        };
        match read(&file, session)? {
            Some(reading) => readings.push(reading),
            None => remove(&file).map_err(Error::io(&file))?,
        }
    }
    Ok(readings)
}

/// The reading in this file, `None` when there is none of this session.
fn read(file: &Path, session: &str) -> Result<Option<Reading>, Error> {
    let bytes = head(file, LARGEST).map_err(Error::io(file))?;
    Ok(bytes
        .and_then(|bytes| serde_json::from_slice::<Reading>(&bytes).ok())
        .filter(|reading| reading.v == Reading::V && reading.session == session))
}

/// Takes the file of this session away once what it says was taken in. A status line may have left
/// a newer reading there since: that one stays for the next engine.
pub fn forget_reading(home: &Home, taken: &Reading) -> Result<(), Error> {
    let Some(file) = home.reading_of(&taken.session) else {
        return Ok(());
    };
    if read(&file, &taken.session)?.is_some_and(|there| there.adds_nothing_to(taken)) {
        remove(&file).map_err(Error::io(&file))?;
    }
    Ok(())
}
