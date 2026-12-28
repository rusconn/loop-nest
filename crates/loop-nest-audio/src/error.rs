use std::{io, result};

use thiserror::Error;

#[derive(Debug, Error)]
pub enum Error {
    #[error("io: {0}")]
    Io(#[from] io::Error),
    #[error("format: {0}")]
    Format(String),
    #[error("decode: {0}")]
    Decode(String),
    #[error("cancelled")]
    Cancelled,
    #[error("output: {0}")]
    Output(String),
}

pub type Result<T> = result::Result<T, Error>;
