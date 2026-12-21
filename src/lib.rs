// Copyright 2027 Brian Langenberger
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! A crate for reading DVD-Audio discs

#![warn(missing_docs)]
#![forbid(unsafe_code)]

use bitstream_io::{BitRead, FromBitStream};
use std::path::{Path, PathBuf};

const SECTOR_SIZE: u64 = 2048;

/// The AUDIO_TS directory of a DVD-Audio disc
///
/// A DVD-Audio disc can be considered a collection of title sets,
/// and each title set is a collection of individual titles.
pub struct Dvda {
    audio_ts: PathBuf,
    titleset_count: u8,
}

impl Dvda {
    /// Given path to "AUDIO_TS" directory, attempt to open disc
    pub fn open<P: AsRef<Path>>(audio_ts: P) -> Result<Self, Error> {
        use bitstream_io::{BigEndian, BitReader};
        use std::fs::File;

        let mut r = BitReader::endian(
            File::open(
                case_insensitive_find(audio_ts.as_ref(), "audio_ts.ifo")?
                    .ok_or(Error::NoAudioTsIfo)?,
            )?,
            BigEndian,
        );

        if r.read::<8, [u8; 12]>()? != [68, 86, 68, 65, 85, 68, 73, 79, 45, 65, 77, 71] {
            return Err(Error::InvalidAudioTsIdentifier);
        }

        r.skip(32)?;
        r.skip(12 * 8)?;
        r.skip(32)?;
        r.skip(16)?;
        r.skip(4 * 8)?;
        r.skip(16)?;
        r.skip(16)?;
        r.skip(8)?;
        r.skip(4 * 8)?;
        r.skip(8)?;
        r.skip(32)?;
        r.skip(10 * 8)?;
        r.skip(8)?;
        let titleset_count = r.read::<8, _>()?;
        r.skip(40 * 8)?;

        Ok(Self {
            audio_ts: audio_ts.as_ref().to_path_buf(),
            titleset_count,
        })
    }

    /// Returns total number of titlesets in disc
    pub fn len(&self) -> u8 {
        self.titleset_count
    }

    /// Given titleset number, returns Titleset
    pub fn open_titleset(&self, titleset: u8) -> Result<Titleset, Error> {
        use std::fs::File;

        Ok(Titleset {
            titles: parse_ats_xx_0_ifo(
                File::open(
                    case_insensitive_find(&self.audio_ts, &format!("ATS_{titleset:02}_0.IFO"))?
                        .ok_or(Error::InvalidTitleset(titleset))?,
                )?,
                titleset,
            )?,
            audio_ts: self.audio_ts.clone(),
            titleset,
        })
    }
}

fn parse_ats_xx_0_ifo(file: std::fs::File, titleset: u8) -> Result<Vec<Title>, Error> {
    use bitstream_io::{BigEndian, BitReader};
    use std::io::SeekFrom;

    struct Offset {
        title_table_offset: u32,
    }

    impl FromBitStream for Offset {
        type Error = std::io::Error;

        fn from_reader<R: BitRead + ?Sized>(r: &mut R) -> Result<Self, Self::Error> {
            r.skip(8)?; // title number
            r.skip(24)?;
            Ok(Self {
                title_table_offset: r.read::<32, _>()?,
            })
        }
    }

    let mut r = BitReader::endian(file, BigEndian);

    if r.read::<8, [u8; 12]>()? != [68, 86, 68, 65, 85, 68, 73, 79, 45, 65, 84, 83] {
        return Err(Error::InvalidAtsIdentifier);
    }

    r.seek_bits(SeekFrom::Start(SECTOR_SIZE * 8))?;

    let title_count = r.read::<16, u16>()?;
    r.skip(16)?;
    r.skip(32)?;

    let offsets = (0..title_count)
        .map(|_| r.parse())
        .collect::<Result<Vec<Offset>, _>>()?;

    Ok(offsets
        .into_iter()
        .map(|o| Title::parse(&mut r, o.title_table_offset.into()))
        .collect::<Result<_, _>>()?)
}

/// A DVD-Audio title set
///
/// A title set can be considered a collection of individual titles.
#[derive(Debug)]
pub struct Titleset {
    audio_ts: PathBuf,
    titleset: u8,
    titles: Vec<Title>,
}

/// A DVD-Audio title
#[derive(Debug)]
struct Title {
    tracks: Vec<Track>,
    indexes: Vec<Index>,
    pts_length: u32,
}

impl Title {
    fn parse(
        r: &mut bitstream_io::BitReader<std::fs::File, bitstream_io::BigEndian>,
        table_offset: u64,
    ) -> Result<Self, Error> {
        use std::io::SeekFrom;

        r.seek_bits(SeekFrom::Start((SECTOR_SIZE + table_offset) * 8))?;
        r.skip(16)?;
        let track_count = r.read::<8, u8>()?;
        let index_count = r.read::<8, u8>()?;
        let pts_length = r.read::<32, _>()?;
        r.skip(32)?;
        let sector_pointers_offset = r.read::<16, u64>()?;
        r.skip(16)?;

        let tracks = (0..track_count)
            .map(|_| r.parse())
            .collect::<Result<_, _>>()?;

        r.seek_bits(SeekFrom::Start(
            (SECTOR_SIZE + table_offset + sector_pointers_offset) * 8,
        ))?;

        let indexes = (0..index_count)
            .map(|_| r.parse())
            .collect::<Result<_, _>>()?;

        Ok(Self {
            tracks,
            pts_length,
            indexes,
        })
    }
}

#[derive(Debug)]
struct Track {
    index_number: u8,
    pts_index: u32,
    pts_length: u32,
}

impl FromBitStream for Track {
    type Error = std::io::Error;

    fn from_reader<R: BitRead + ?Sized>(r: &mut R) -> Result<Self, Self::Error> {
        r.skip(32)?;
        let index_number = r.read::<8, _>()?;
        r.skip(8)?;
        let pts_index = r.read::<32, _>()?;
        let pts_length = r.read::<32, _>()?;
        r.skip(48)?;

        Ok(Self {
            index_number,
            pts_index,
            pts_length,
        })
    }
}

#[derive(Debug)]
struct Index {
    first_sector: u32,
    last_sector: u32,
}

impl FromBitStream for Index {
    type Error = std::io::Error;

    fn from_reader<R: BitRead + ?Sized>(r: &mut R) -> Result<Self, Self::Error> {
        r.skip(32)?; // index ID
        Ok(Self {
            first_sector: r.read::<32, _>()?,
            last_sector: r.read::<32, _>()?,
        })
    }
}

/// A unified DVD-Audio error
#[derive(Debug)]
pub enum Error {
    /// An I/O error during reading
    Io(std::io::Error),
    /// No "AUDIO_TS.IFO" file found in "AUDIO_TS" directory
    NoAudioTsIfo,
    /// Invalid AUDIO_TS.IFO identifier
    InvalidAudioTsIdentifier,
    /// Invalid title set
    InvalidTitleset(u8),
    /// Invalid ATS_XX_0.IFO identifier
    InvalidAtsIdentifier,
}

impl std::error::Error for Error {}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Self::Io(err) => err.fmt(f),
            Self::NoAudioTsIfo => "no \"AUDIO_TS.IFO\" found".fmt(f),
            Self::InvalidAudioTsIdentifier => "invalid AUDIO_TS.IFO identifier".fmt(f),
            Self::InvalidTitleset(num) => write!(f, "invalid titleset {num}"),
            Self::InvalidAtsIdentifier => "invalid ATS_XX_0.IFO identifier".fmt(f),
        }
    }
}

impl From<std::io::Error> for Error {
    fn from(err: std::io::Error) -> Self {
        Self::Io(err)
    }
}

fn case_insensitive_find(dir: &Path, filename: &str) -> std::io::Result<Option<PathBuf>> {
    for entry in dir.read_dir()? {
        let entry = entry?;
        if let Ok(name) = entry.file_name().into_string()
            && filename.eq_ignore_ascii_case(&name)
        {
            return Ok(Some(entry.path()));
        }
    }
    Ok(None)
}
