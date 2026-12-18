//! Deterministic `ACTYP01` binary encoder and bounds-checked decoder.

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;

use crate::AircraftPackError;
use crate::model::{
    AircraftClass, AircraftModelEntry, AircraftTypeDatabase, AircraftTypePackMetadata,
    AircraftTypeRecord, EngineType, FaaWeightClass, IcaoWtc, ManufacturerAlias,
};

/// First eight bytes of every `ACTYP01` aircraft type pack.
pub(crate) const MAGIC: &[u8; 8] = b"ACTYP01\0";
/// Current `ACTYP01` format version.
pub(crate) const VERSION: u16 = 1;

fn corrupt(detail: &'static str) -> AircraftPackError {
    AircraftPackError(detail)
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], AircraftPackError> {
        let (head, rest) = self
            .0
            .split_at_checked(n)
            .ok_or_else(|| corrupt("aircraft pack: truncated"))?;
        self.0 = rest;
        Ok(head)
    }

    fn u8(&mut self) -> Result<u8, AircraftPackError> {
        self.take(1)?
            .first()
            .copied()
            .ok_or_else(|| corrupt("aircraft pack: truncated u8"))
    }

    fn u16(&mut self) -> Result<u16, AircraftPackError> {
        let bytes: [u8; 2] = self
            .take(2)?
            .try_into()
            .map_err(|_| corrupt("aircraft pack: truncated u16"))?;
        Ok(u16::from_le_bytes(bytes))
    }

    fn str_u8(&mut self) -> Result<String, AircraftPackError> {
        let len = usize::from(self.u8()?);
        let raw = self.take(len)?;
        let s = core::str::from_utf8(raw).map_err(|_| corrupt("aircraft pack: invalid utf8"))?;
        Ok(String::from(s))
    }

    fn str_u16(&mut self) -> Result<String, AircraftPackError> {
        let len = usize::from(self.u16()?);
        let raw = self.take(len)?;
        let s = core::str::from_utf8(raw).map_err(|_| corrupt("aircraft pack: invalid utf8"))?;
        Ok(String::from(s))
    }
}

fn decode_class(b: u8) -> Result<AircraftClass, AircraftPackError> {
    Ok(match b {
        0 => AircraftClass::FixedWing,
        1 => AircraftClass::Amphibian,
        2 => AircraftClass::Seaplane,
        3 => AircraftClass::Helicopter,
        4 => AircraftClass::Gyroplane,
        5 => AircraftClass::PoweredLift,
        6 => AircraftClass::Special,
        _ => return Err(corrupt("aircraft pack: invalid class byte")),
    })
}

fn encode_class(c: AircraftClass) -> u8 {
    match c {
        AircraftClass::FixedWing => 0,
        AircraftClass::Amphibian => 1,
        AircraftClass::Seaplane => 2,
        AircraftClass::Helicopter => 3,
        AircraftClass::Gyroplane => 4,
        AircraftClass::PoweredLift => 5,
        AircraftClass::Special => 6,
    }
}

fn decode_engine_type(b: u8) -> Result<EngineType, AircraftPackError> {
    Ok(match b {
        0 => EngineType::Piston,
        1 => EngineType::Turboprop,
        2 => EngineType::Jet,
        3 => EngineType::Electric,
        4 => EngineType::Rocket,
        5 => EngineType::Unknown,
        _ => return Err(corrupt("aircraft pack: invalid engine type byte")),
    })
}

fn encode_engine_type(e: EngineType) -> u8 {
    match e {
        EngineType::Piston => 0,
        EngineType::Turboprop => 1,
        EngineType::Jet => 2,
        EngineType::Electric => 3,
        EngineType::Rocket => 4,
        EngineType::Unknown => 5,
    }
}

fn decode_faa_weight(b: u8) -> Result<FaaWeightClass, AircraftPackError> {
    Ok(match b {
        0 => FaaWeightClass::Small,
        1 => FaaWeightClass::SmallPlus,
        2 => FaaWeightClass::Large,
        3 => FaaWeightClass::Heavy,
        4 => FaaWeightClass::Super,
        5 => FaaWeightClass::Unknown,
        _ => return Err(corrupt("aircraft pack: invalid faa weight byte")),
    })
}

fn encode_faa_weight(w: FaaWeightClass) -> u8 {
    match w {
        FaaWeightClass::Small => 0,
        FaaWeightClass::SmallPlus => 1,
        FaaWeightClass::Large => 2,
        FaaWeightClass::Heavy => 3,
        FaaWeightClass::Super => 4,
        FaaWeightClass::Unknown => 5,
    }
}

fn decode_wtc(b: u8) -> Result<IcaoWtc, AircraftPackError> {
    Ok(match b {
        0 => IcaoWtc::Light,
        1 => IcaoWtc::LightOrMedium,
        2 => IcaoWtc::Medium,
        3 => IcaoWtc::MediumOrHeavy,
        4 => IcaoWtc::Heavy,
        5 => IcaoWtc::Super,
        6 => IcaoWtc::Unspecified,
        _ => return Err(corrupt("aircraft pack: invalid wtc byte")),
    })
}

fn encode_wtc(w: IcaoWtc) -> u8 {
    match w {
        IcaoWtc::Light => 0,
        IcaoWtc::LightOrMedium => 1,
        IcaoWtc::Medium => 2,
        IcaoWtc::MediumOrHeavy => 3,
        IcaoWtc::Heavy => 4,
        IcaoWtc::Super => 5,
        IcaoWtc::Unspecified => 6,
    }
}

fn read_metadata(reader: &mut Reader<'_>) -> Result<AircraftTypePackMetadata, AircraftPackError> {
    let edition = reader.str_u16()?;
    let effective_date = reader.str_u16()?;
    let source_sha256 = reader.str_u16()?;
    let notices_count = usize::from(reader.u16()?);
    let mut notices = Vec::with_capacity(notices_count.min(reader.0.len()));
    for _ in 0..notices_count {
        notices.push(reader.str_u16()?);
    }
    Ok(AircraftTypePackMetadata {
        edition,
        effective_date,
        notices,
        source_sha256,
    })
}

fn read_mfr_table(reader: &mut Reader<'_>) -> Result<Vec<String>, AircraftPackError> {
    let count = usize::from(reader.u16()?);
    let mut table = Vec::with_capacity(count.min(reader.0.len()));
    for _ in 0..count {
        table.push(reader.str_u16()?);
    }
    Ok(table)
}

fn read_aliases(
    reader: &mut Reader<'_>,
    mfrs: &[String],
) -> Result<Vec<ManufacturerAlias>, AircraftPackError> {
    let count = usize::from(reader.u16()?);
    let mut aliases = Vec::with_capacity(count.min(reader.0.len()));
    for _ in 0..count {
        let idx = usize::from(reader.u16()?);
        let code = mfrs
            .get(idx)
            .cloned()
            .ok_or_else(|| corrupt("aircraft pack: alias manufacturer index out of bounds"))?;
        let full_count = usize::from(reader.u16()?);
        let mut full_names = Vec::with_capacity(full_count.min(reader.0.len()));
        for _ in 0..full_count {
            full_names.push(reader.str_u16()?);
        }
        aliases.push(ManufacturerAlias { code, full_names });
    }
    Ok(aliases)
}

fn read_record(
    reader: &mut Reader<'_>,
    mfrs: &[String],
) -> Result<AircraftTypeRecord, AircraftPackError> {
    let designator = reader.str_u8()?;
    let flags = reader.u8()?;
    let class = decode_class(reader.u8()?)?;
    let engine_count = reader.u8()?;
    let engine_type = decode_engine_type(reader.u8()?)?;
    let faa_weight = decode_faa_weight(reader.u8()?)?;
    let icao_wtc = decode_wtc(reader.u8()?)?;
    let cwt_byte = reader.u8()?;
    let cwt = (cwt_byte != 0).then_some(cwt_byte);
    let srs = reader.u8()?;
    let lahso = reader.u8()?;
    let model_count = usize::from(reader.u16()?);
    let mut models = Vec::with_capacity(model_count.min(reader.0.len()));
    for _ in 0..model_count {
        let mfr_idx = usize::from(reader.u16()?);
        let manufacturer_code = mfrs
            .get(mfr_idx)
            .cloned()
            .ok_or_else(|| corrupt("aircraft pack: model manufacturer index out of bounds"))?;
        let model = reader.str_u16()?;
        models.push(AircraftModelEntry {
            manufacturer_code,
            model,
        });
    }
    Ok(AircraftTypeRecord {
        designator,
        non_icao: (flags & 1) != 0,
        class,
        engine_count,
        engine_type,
        faa_weight,
        icao_wtc,
        cwt,
        srs,
        lahso,
        models,
    })
}

pub(crate) fn decode_pack(bytes: &[u8]) -> Result<AircraftTypeDatabase, AircraftPackError> {
    let mut reader = Reader(bytes);
    if reader.take(MAGIC.len())? != MAGIC.as_slice() {
        return Err(corrupt("aircraft pack: bad magic"));
    }
    if reader.u16()? != VERSION {
        return Err(corrupt("aircraft pack: unsupported version"));
    }
    let metadata = read_metadata(&mut reader)?;
    let mfrs = read_mfr_table(&mut reader)?;
    let aliases = read_aliases(&mut reader, &mfrs)?;
    let record_count = usize::from(reader.u16()?);
    let mut records = Vec::with_capacity(record_count.min(reader.0.len()));
    for _ in 0..record_count {
        records.push(read_record(&mut reader, &mfrs)?);
    }
    if !reader.0.is_empty() {
        return Err(corrupt("aircraft pack: trailing bytes"));
    }
    Ok(AircraftTypeDatabase::from_parts(metadata, aliases, records))
}

fn push_u16(buf: &mut Vec<u8>, n: usize) -> Result<(), AircraftPackError> {
    let v = u16::try_from(n).map_err(|_| corrupt("aircraft pack: u16 overflow"))?;
    buf.extend_from_slice(&v.to_le_bytes());
    Ok(())
}

fn push_str_u8(buf: &mut Vec<u8>, s: &str) -> Result<(), AircraftPackError> {
    let len = u8::try_from(s.len()).map_err(|_| corrupt("aircraft pack: u8 string overflow"))?;
    buf.push(len);
    buf.extend_from_slice(s.as_bytes());
    Ok(())
}

fn push_str_u16(buf: &mut Vec<u8>, s: &str) -> Result<(), AircraftPackError> {
    push_u16(buf, s.len())?;
    buf.extend_from_slice(s.as_bytes());
    Ok(())
}

fn intern_mfr<'a>(code: &'a str, map: &mut BTreeMap<&'a str, u16>, list: &mut Vec<&'a str>) {
    if !map.contains_key(code) {
        let idx = u16::try_from(list.len()).unwrap_or(u16::MAX);
        map.insert(code, idx);
        list.push(code);
    }
}

fn collect_mfrs(db: &AircraftTypeDatabase) -> (Vec<&str>, BTreeMap<&str, u16>) {
    let mut map: BTreeMap<&str, u16> = BTreeMap::new();
    let mut list: Vec<&str> = Vec::new();
    for alias in &db.aliases {
        intern_mfr(alias.code.as_str(), &mut map, &mut list);
    }
    for rec in &db.records {
        for m in &rec.models {
            intern_mfr(m.manufacturer_code.as_str(), &mut map, &mut list);
        }
    }
    (list, map)
}

pub(crate) fn encode_pack(db: &AircraftTypeDatabase) -> Result<Vec<u8>, AircraftPackError> {
    let mut out = Vec::new();
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&VERSION.to_le_bytes());
    push_str_u16(&mut out, &db.metadata.edition)?;
    push_str_u16(&mut out, &db.metadata.effective_date)?;
    push_str_u16(&mut out, &db.metadata.source_sha256)?;
    push_u16(&mut out, db.metadata.notices.len())?;
    for n in &db.metadata.notices {
        push_str_u16(&mut out, n)?;
    }
    let (mfrs, mfr_idx) = collect_mfrs(db);
    push_u16(&mut out, mfrs.len())?;
    for m in &mfrs {
        push_str_u16(&mut out, m)?;
    }
    push_u16(&mut out, db.aliases.len())?;
    for alias in &db.aliases {
        let idx = *mfr_idx
            .get(alias.code.as_str())
            .ok_or_else(|| corrupt("aircraft pack: missing interned alias mfr"))?;
        out.extend_from_slice(&idx.to_le_bytes());
        push_u16(&mut out, alias.full_names.len())?;
        for full in &alias.full_names {
            push_str_u16(&mut out, full)?;
        }
    }
    encode_records(&mut out, &db.records, &mfr_idx)?;
    Ok(out)
}

fn encode_records(
    out: &mut Vec<u8>,
    records: &[AircraftTypeRecord],
    mfr_idx: &BTreeMap<&str, u16>,
) -> Result<(), AircraftPackError> {
    push_u16(out, records.len())?;
    for rec in records {
        push_str_u8(out, &rec.designator)?;
        out.push(u8::from(rec.non_icao));
        out.push(encode_class(rec.class));
        out.push(rec.engine_count);
        out.push(encode_engine_type(rec.engine_type));
        out.push(encode_faa_weight(rec.faa_weight));
        out.push(encode_wtc(rec.icao_wtc));
        out.push(rec.cwt.unwrap_or(0));
        out.push(rec.srs);
        out.push(rec.lahso);
        push_u16(out, rec.models.len())?;
        for m in &rec.models {
            let idx = *mfr_idx
                .get(m.manufacturer_code.as_str())
                .ok_or_else(|| corrupt("aircraft pack: missing interned model mfr"))?;
            out.extend_from_slice(&idx.to_le_bytes());
            push_str_u16(out, &m.model)?;
        }
    }
    Ok(())
}
