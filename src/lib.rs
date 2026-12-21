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

use bitstream_io::{BitRead, FromBitStream, FromBitStreamUsing};
use std::path::{Path, PathBuf};
use std::time::Duration;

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
    pub fn titlesets(&self) -> u8 {
        self.titleset_count
    }

    /// Given titleset number, returns Titleset
    pub fn open_titleset(&self, titleset: u8) -> Result<Titleset, Error> {
        use std::fs::File;

        Ok(Titleset {
            titles: parse_ats_xx_0_ifo(File::open(
                case_insensitive_find(&self.audio_ts, &format!("ATS_{titleset:02}_0.IFO"))?
                    .ok_or(Error::InvalidTitleset(titleset))?,
            )?)?,
            audio_ts: self.audio_ts.clone(),
            titleset,
        })
    }
}

fn parse_ats_xx_0_ifo(file: std::fs::File) -> Result<Vec<Title>, Error> {
    use bitstream_io::{BigEndian, BitReader, FromBitStreamUsing};
    use std::io::SeekFrom;

    struct Offset {
        title_number: u16,
        title_table_offset: u32,
    }

    impl FromBitStreamUsing for Offset {
        type Context = u16;
        type Error = std::io::Error;

        fn from_reader<R: BitRead + ?Sized>(
            r: &mut R,
            title_number: u16,
        ) -> Result<Self, Self::Error> {
            r.skip(8)?; // title number
            r.skip(24)?;
            Ok(Self {
                title_number,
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

    let offsets = (1..=title_count)
        .map(|n| r.parse_using(n))
        .collect::<Result<Vec<Offset>, _>>()?;

    offsets
        .into_iter()
        .map(|o| Title::parse(&mut r, o.title_table_offset.into(), o.title_number))
        .collect::<Result<_, _>>()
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

impl Titleset {
    /// A slice of all titles in this title set
    pub fn titles(&self) -> &[Title] {
        &self.titles
    }
}

/// A DVD-Audio title
#[derive(Debug)]
pub struct Title {
    number: u16,
    tracks: Vec<Track>,
    indexes: Vec<Index>,
    pts_length: u32,
}

impl Title {
    /// Returns title's number, starting from 1
    pub fn number(&self) -> u16 {
        self.number
    }

    /// Returns the number of tracks in the title
    pub fn track_count(&self) -> usize {
        self.tracks.len()
    }

    /// Returns total length of title in PTS ticks
    ///
    /// There are 90000 PTS ticks per second
    pub fn pts_length(&self) -> u32 {
        self.pts_length
    }

    /// Returns total duration of title
    pub fn duration(&self) -> Duration {
        pts_ticks_to_duration(self.pts_length)
    }

    /// Given track number, returns track if present
    pub fn get_track(&self, track: usize) -> Option<&Track> {
        self.tracks.get(track)
    }

    /// A slice of all tracks in this title
    pub fn tracks(&self) -> &[Track] {
        &self.tracks
    }

    /// A slice of all indexes in this title
    pub fn indexes(&self) -> &[Index] {
        &self.indexes
    }
}

impl Title {
    fn parse(
        r: &mut bitstream_io::BitReader<std::fs::File, bitstream_io::BigEndian>,
        table_offset: u64,
        title_number: u16,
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

        let tracks = (1..=track_count)
            .map(|track_num| r.parse_using(track_num))
            .collect::<Result<_, _>>()?;

        r.seek_bits(SeekFrom::Start(
            (SECTOR_SIZE + table_offset + sector_pointers_offset) * 8,
        ))?;

        let indexes = (0..index_count)
            .map(|_| r.parse())
            .collect::<Result<_, _>>()?;

        Ok(Self {
            number: title_number,
            tracks,
            pts_length,
            indexes,
        })
    }
}

/// An individual track within a title
#[derive(Debug)]
pub struct Track {
    number: u8,
    index_number: u8,

    pts_index: u32,
    pts_length: u32,
}

impl Track {
    /// The track's number, starting from 1
    pub fn number(&self) -> u8 {
        self.number
    }

    /// The track's index number, starting from 1
    pub fn index_number(&self) -> u8 {
        self.index_number
    }

    /// Returns total length of track in PTS ticks
    ///
    /// There are 90000 PTS ticks per second
    pub fn pts_length(&self) -> u32 {
        self.pts_length
    }

    /// Returns index of track in PTS ticks
    ///
    /// There are 90000 PTS ticks per second
    pub fn pts_index(&self) -> u32 {
        self.pts_index
    }

    /// Returns total duration of track
    pub fn duration(&self) -> Duration {
        pts_ticks_to_duration(self.pts_length)
    }

    /// Returns index of track
    pub fn index(&self) -> Duration {
        pts_ticks_to_duration(self.pts_index)
    }
}

impl FromBitStreamUsing for Track {
    type Context = u8;
    type Error = std::io::Error;

    fn from_reader<R: BitRead + ?Sized>(r: &mut R, track_number: u8) -> Result<Self, Self::Error> {
        r.skip(32)?;
        let index_number = r.read::<8, _>()?;
        r.skip(8)?;
        let pts_index = r.read::<32, _>()?;
        let pts_length = r.read::<32, _>()?;
        r.skip(48)?;

        Ok(Self {
            number: track_number,
            index_number,
            pts_index,
            pts_length,
        })
    }
}

/// A track's index points, indicating its sector range
#[derive(Debug)]
pub struct Index {
    first_sector: u32,
    last_sector: u32,
}

impl Index {
    /// The index's first sector
    pub fn first_sector(&self) -> u32 {
        self.first_sector
    }

    /// The index's last sector
    pub fn last_sector(&self) -> u32 {
        self.last_sector
    }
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

fn pts_ticks_to_duration(pts_ticks: u32) -> Duration {
    const TICKS_PER_SECOND: f64 = 90_000.0;

    Duration::from_secs_f64(f64::from(pts_ticks) / TICKS_PER_SECOND)
}
