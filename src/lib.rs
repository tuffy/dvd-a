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
use std::num::NonZero;
use std::path::{Path, PathBuf};
use std::time::Duration;

const SECTOR_SIZE: u64 = 2048;

#[derive(Clone, Debug)]
struct DiscPath {
    audio_ts: PathBuf, // AUDIO_TS directory
                       // TODO - include optional cdrom device, if necessary
}

impl DiscPath {
    /// Find filename in AUDIO_TS directory, case-insensitively
    fn find(&self, filename: &str) -> std::io::Result<Option<PathBuf>> {
        for entry in self.audio_ts.read_dir()? {
            let entry = entry?;
            if let Ok(name) = entry.file_name().into_string()
                && filename.eq_ignore_ascii_case(&name)
            {
                return Ok(Some(entry.path()));
            }
        }
        Ok(None)
    }
}

/// A DVD-Audio disc
///
/// A DVD-Audio disc can be considered a collection of title sets,
/// and each title set is a collection of individual titles.
pub struct Dvda {
    disc: DiscPath,

    titleset_count: u8,
}

impl Dvda {
    /// Given path to "AUDIO_TS" directory, attempt to open disc
    pub fn open<P: AsRef<Path>>(audio_ts: P) -> Result<Self, Error> {
        use bitstream_io::{BigEndian, BitReader};
        use std::fs::File;

        let disc = DiscPath {
            audio_ts: audio_ts.as_ref().to_path_buf(),
        };

        let mut r = BitReader::endian(
            File::open(disc.find("audio_ts.ifo")?.ok_or(Error::NoAudioTsIfo)?)?,
            BigEndian,
        );

        if r.read_to::<[u8; 12]>()? != [68, 86, 68, 65, 85, 68, 73, 79, 45, 65, 77, 71] {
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
            disc,
            titleset_count,
        })
    }

    /// Returns total number of titlesets in disc
    pub fn titlesets(&self) -> u8 {
        self.titleset_count
    }

    /// Opens default title set
    pub fn open_default_titleset(&self) -> Result<Titleset<'_>, Error> {
        self.open_titleset(NonZero::<u8>::MIN)
    }

    /// Given titleset number, returns Titleset
    pub fn open_titleset(&self, titleset: NonZero<u8>) -> Result<Titleset<'_>, Error> {
        use std::fs::File;

        Ok(Titleset {
            titles: parse_ats_xx_0_ifo(File::open(
                self.disc
                    .find(&format!("ATS_{titleset:02}_0.IFO"))?
                    .ok_or(Error::InvalidTitleset(titleset))?,
            )?)?,
            disc: &self.disc,
            number: titleset,
        })
    }
}

fn parse_ats_xx_0_ifo(file: std::fs::File) -> Result<Vec<TitlesetTitle>, Error> {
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

    if r.read_to::<[u8; 12]>()? != [68, 86, 68, 65, 85, 68, 73, 79, 45, 65, 84, 83] {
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
        .map(|o| TitlesetTitle::parse(&mut r, o.title_table_offset.into()))
        .collect::<Result<_, _>>()
}

/// A DVD-Audio title set
///
/// A title set can be considered a collection of individual titles.
#[derive(Debug)]
pub struct Titleset<'d> {
    disc: &'d DiscPath,

    number: NonZero<u8>,

    // all the titles in the "ATS_XX_0.IFO" file
    // where "XX" is our title set number starting from "01"
    titles: Vec<TitlesetTitle>,
}

impl Titleset<'_> {
    /// Title set's number
    pub fn number(&self) -> NonZero<u8> {
        self.number
    }

    /// Returns total number of titles in title set
    pub fn len(&self) -> usize {
        self.titles.len()
    }

    /// Returns whether title set is empty
    pub fn is_empty(&self) -> bool {
        self.titles.is_empty()
    }

    /// Given title number, return Title if present
    pub fn title(&self, title: NonZero<u8>) -> Option<Title<'_>> {
        self.titles
            .get(usize::from(title.get()) - 1)
            .map(|t| Title::new(self.disc, title, t))
    }

    /// Iterates over all titles in title set
    pub fn titles(&self) -> impl Iterator<Item = Title<'_>> {
        self.titles
            .iter()
            .zip(NonZero::<u8>::MIN..)
            .map(|(t, n)| Title::new(self.disc, n, t))
    }
}

#[derive(Debug)]
struct TitlesetTitle {
    pts_length: u32,
    tracks: Vec<TitleTrack>,
}

impl TitlesetTitle {
    fn parse(
        r: &mut bitstream_io::BitReader<std::fs::File, bitstream_io::BigEndian>,
        table_offset: u64,
    ) -> Result<Self, Error> {
        use std::io::SeekFrom;

        struct Track {
            number: u8,
            index_number: u8,
            pts_index: u32,
            pts_length: u32,
        }

        impl FromBitStreamUsing for Track {
            type Context = u8;
            type Error = std::io::Error;

            fn from_reader<R: BitRead + ?Sized>(
                r: &mut R,
                track_number: u8,
            ) -> Result<Self, Self::Error> {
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
            .collect::<Result<Vec<Track>, _>>()?;

        r.seek_bits(SeekFrom::Start(
            (SECTOR_SIZE + table_offset + sector_pointers_offset) * 8,
        ))?;

        let indexes = (0..index_count)
            .map(|_| r.parse())
            .collect::<Result<Vec<Index>, _>>()?;

        Ok(Self {
            pts_length,
            tracks: tracks
                .into_iter()
                .map(|t| TitleTrack {
                    number: t.number,
                    pts_index: t.pts_index,
                    pts_length: t.pts_length,
                    first_sector: indexes
                        .get(usize::from(t.index_number).saturating_sub(1))
                        .map(|i| i.first_sector)
                        .unwrap_or_default(),
                    last_sector: indexes
                        .get(usize::from(t.index_number).saturating_sub(1))
                        .map(|i| i.last_sector)
                        .unwrap_or_default(),
                })
                .collect(),
        })
    }
}

/// A DVD-Audio title
///
/// Each DVD-Audio title may contain multiple tracks
pub struct Title<'d> {
    disc: &'d DiscPath,
    number: NonZero<u8>,
    pts_length: u32,
    tracks: &'d [TitleTrack],
}

impl<'d> Title<'d> {
    fn new(disc: &'d DiscPath, number: NonZero<u8>, title: &'d TitlesetTitle) -> Self {
        Self {
            disc,
            number,
            pts_length: title.pts_length,
            tracks: &title.tracks,
        }
    }

    /// Title's number
    pub fn number(&self) -> NonZero<u8> {
        self.number
    }

    /// Duration of title
    pub fn length(&self) -> Duration {
        pts_ticks_to_duration(self.pts_length)
    }

    /// Duration of track in PTS ticks
    ///
    /// There are 90000 PTS ticks per second
    pub fn pts_length(&self) -> u32 {
        self.pts_length
    }

    /// Iterates over all tracks in title
    pub fn tracks(&self) -> impl Iterator<Item = Track<'_>> {
        self.tracks
            .iter()
            .map(|t| Track::new(self.disc, self.number, t))
    }
}

#[derive(Debug)]
struct TitleTrack {
    number: u8,
    pts_index: u32,
    pts_length: u32,
    first_sector: u32,
    last_sector: u32,
}

/// A DVD-Audio track
pub struct Track<'d> {
    disc: &'d DiscPath,
    title_number: NonZero<u8>,
    track: &'d TitleTrack,
}

impl<'d> Track<'d> {
    fn new(disc: &'d DiscPath, title_number: NonZero<u8>, track: &'d TitleTrack) -> Self {
        Self {
            disc,
            title_number,
            track,
        }
    }

    /// Track's number
    pub fn number(&self) -> u8 {
        self.track.number
    }

    /// Track's first sector
    pub fn first_sector(&self) -> u32 {
        self.track.first_sector
    }

    /// Track's last sector
    pub fn last_sector(&self) -> u32 {
        self.track.last_sector
    }

    /// Duration of track
    pub fn length(&self) -> Duration {
        pts_ticks_to_duration(self.track.pts_length)
    }

    /// Duration of track in PTS ticks
    ///
    /// There are 90000 PTS ticks per second
    pub fn pts_length(&self) -> u32 {
        self.track.pts_length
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
    InvalidTitleset(NonZero<u8>),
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

fn pts_ticks_to_duration(pts_ticks: u32) -> Duration {
    const TICKS_PER_SECOND: u32 = 90_000;
    const NANOS_PER_SECOND: u64 = 1_000_000_000;

    Duration::new(
        (pts_ticks / TICKS_PER_SECOND).into(),
        (u64::from(pts_ticks % TICKS_PER_SECOND) * NANOS_PER_SECOND / u64::from(TICKS_PER_SECOND))
            .try_into()
            .unwrap(),
    )
}
