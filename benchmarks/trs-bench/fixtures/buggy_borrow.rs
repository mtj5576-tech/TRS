//! TRS-Bench L2 Rust verifier fixture: intentional borrow-checker failures (E0502 and E0382).
//! Used to verify structured rustc JSON diagnostic extraction and Treefinement repair loops.

/// Fails with E0502: immutable borrow of `records` remains active across mutable `push`.
pub fn append_first_clone_buggy(records: &mut Vec<String>) -> usize {
    let first_ref: &str = match records.first() {
        Some(item) => item.as_str(),
        None => return 0,
    };
    records.push(String::from("extra"));
    first_ref.len()
}

/// Fails with E0382: value moved into `consume_buffer` and subsequently borrowed.
pub fn double_consume_buggy(buffer: Vec<u8>) -> usize {
    let total = consume_buffer(buffer);
    total + buffer.len()
}

fn consume_buffer(data: Vec<u8>) -> usize {
    data.len()
}
