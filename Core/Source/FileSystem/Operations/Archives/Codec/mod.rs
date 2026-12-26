mod Abi;
mod Bridge;
mod Decode;
mod Encode;
#[cfg(test)]
mod Tests;

pub use Decode::Reader;
pub use Encode::Create;
use std::io;
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Format {
    Zip,
    SevenZip,
    Rar,
    Tar,
    Gzip,
}

impl Format {
    fn Class(self) -> u8 {
        match self {
            Self::Zip => 0x01,
            Self::SevenZip => 0x07,
            Self::Rar => 0x03,
            Self::Tar => 0xEE,
            Self::Gzip => 0xEF,
        }
    }
}

#[derive(Debug)]
pub enum Error {
    NeedPassword,
    Cancelled,
    Message(String),
}

impl From<io::Error> for Error {
    fn from(Value: io::Error) -> Self { Self::Message(Value.to_string()) }
}

#[derive(Debug)]
pub struct Entry {
    pub Index: u32,
    pub Name: String,
    pub IsDir: bool,
    pub Size: Option<u64>,
    pub Modified: u64,
    pub Encrypted: bool,
    pub Special: bool,
}

pub struct Source {
    pub Path: PathBuf,
    pub Name: String,
    pub IsDir: bool,
    pub Size: u64,
    pub Modified: u64,
}

type Cancellation<'a> = dyn Fn() -> bool + Sync + 'a;
type Progress<'a> = dyn Fn(u64, u64) + Sync + 'a;
const MaxEntries: usize = 1_000_000;
