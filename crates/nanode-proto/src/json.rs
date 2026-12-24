//! The size of a value on the wire, for limits and logs that need only that.

use std::io;

use serde::Serialize;

/// How many bytes `value` takes as JSON, counted without keeping them.
pub fn encoded_len<T: Serialize + ?Sized>(value: &T) -> Result<usize, serde_json::Error> {
    let mut counter = Counter(0);
    serde_json::to_writer(&mut counter, value)?;
    Ok(counter.0)
}

/// A writer that counts what it is given and drops it.
struct Counter(usize);

impl io::Write for Counter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0 += bytes.len();
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_length_is_that_of_the_text() {
        let value = serde_json::json!({ "text": "aé日🦀\n\"b\"", "n": [1, 2.5, null] });
        assert_eq!(encoded_len(&value).unwrap(), value.to_string().len());
    }
}
