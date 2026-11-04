//! Consent mapping (D11): UMP, TCF, GPP and ATT values to the simulation's consent facets
//! and Firebase's consent types.
//!
//! [`derive`] is a pure function that implements the contract's table row by row
//! (`docs/platform-services.md`, "Consent mapping and Firebase consent mode"). Shells never
//! map purposes: they forward the raw values in `consent.info` and the driver calls this.
//!
//! * Purpose `p` is consented when character `p` (1-based) of `IABTCF_PurposeConsents` is
//!   `1`; Google's vendor consent is character 755 of `IABTCF_VendorConsents`.
//!   Legitimate-interest bits are recorded by the shell but never grant a facet.
//! * The US section table is GPP section ids 6 to 27. Section 7 (`usnat`, versions 1 and 2)
//!   and section 13 (`usfl`) are decoded; any other listed section, and any listed section
//!   that fails to decode, counts as every opt-out set.
//! * No value is ever more permissive than Google's own TCF inference (purpose 1 denied
//!   denies `ad_storage` and `ad_user_data`; purpose 7 denied denies `ad_user_data`;
//!   purpose 3 or 4 denied denies `ad_personalization`).
use crate::bindings::{Bindings, CrashConsent};
use crate::port::ConsentInfo;
use engine_platform::wire::{
    AdsPolicy, AgeTreatment, AllowDeny, AttStatus, ConsentState, ConsentStatus, Personalized,
    Regime,
};
use serde::{Deserialize, Serialize};

/// The 1-based character of `IABTCF_VendorConsents` that records Google's consent.
pub const GOOGLE_VENDOR_POSITION: usize = 755;
/// First and last GPP section id of the US table.
pub const US_SECTIONS: std::ops::RangeInclusive<u64> = 6..=27;
pub const GPP_USNAT: u64 = 7;
pub const GPP_USFL: u64 = 13;

/// The bindings inputs of the mapping.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConsentInputs {
    /// TCF purposes that must be consented before analytics is `allowed` under GDPR.
    pub analytics_purposes: Vec<u8>,
    pub crash_consent: CrashConsent,
}
impl ConsentInputs {
    pub fn from_bindings(bindings: &Bindings) -> Self {
        Self {
            analytics_purposes: bindings.consent.analytics_purposes.clone(),
            crash_consent: bindings.crash.consent,
        }
    }
}
impl Default for ConsentInputs {
    fn default() -> Self {
        Self::from_bindings(&Bindings::default())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConsentValue {
    Granted,
    Denied,
}
impl ConsentValue {
    pub fn granted(self) -> bool {
        self == ConsentValue::Granted
    }
    fn of(granted: bool) -> Self {
        if granted {
            ConsentValue::Granted
        } else {
            ConsentValue::Denied
        }
    }
}

/// Firebase's four consent types, sent with `reconcile.consent_mode`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConsentMode {
    pub analytics_storage: ConsentValue,
    pub ad_storage: ConsentValue,
    pub ad_user_data: ConsentValue,
    pub ad_personalization: ConsentValue,
}
impl ConsentMode {
    /// Every type denied: the export defaults and the "before the first `consent.info`" row.
    pub const DENIED: ConsentMode = ConsentMode {
        analytics_storage: ConsentValue::Denied,
        ad_storage: ConsentValue::Denied,
        ad_user_data: ConsentValue::Denied,
        ad_personalization: ConsentValue::Denied,
    };
}

/// US opt-outs recorded by the listed US GPP sections.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UsOptOuts {
    pub sale: bool,
    pub sharing: bool,
    pub targeted_advertising: bool,
}
impl UsOptOuts {
    const EVERY: UsOptOuts = UsOptOuts {
        sale: true,
        sharing: true,
        targeted_advertising: true,
    };
    fn merge(self, other: UsOptOuts) -> UsOptOuts {
        UsOptOuts {
            sale: self.sale || other.sale,
            sharing: self.sharing || other.sharing,
            targeted_advertising: self.targeted_advertising || other.targeted_advertising,
        }
    }
}

// ------------------------------------------------------------------ TCF

fn purpose_consented(purposes: Option<&str>, purpose: u8) -> bool {
    purposes
        .and_then(|text| text.as_bytes().get(usize::from(purpose).checked_sub(1)?))
        .is_some_and(|c| *c == b'1')
}
fn all_purposes(purposes: Option<&str>, wanted: &[u8]) -> bool {
    wanted.iter().all(|p| purpose_consented(purposes, *p))
}
fn google_vendor(vendors: Option<&str>) -> bool {
    vendors
        .and_then(|text| text.as_bytes().get(GOOGLE_VENDOR_POSITION - 1))
        .is_some_and(|c| *c == b'1')
}

// ------------------------------------------------------------------ GPP

/// A GPP segment as a bit string. GPP encodes bits six at a time in the web-safe base64
/// alphabet with no byte alignment (the header `DBABM` is 30 bits), so a byte-oriented
/// base64 decoder rejects valid strings; each character is decoded on its own.
struct Bits {
    sextets: Vec<u8>,
    pos: usize,
}
impl Bits {
    fn of(segment: &str) -> Option<Bits> {
        let sextets = segment
            .trim_end_matches('=')
            .bytes()
            .map(|c| match c {
                b'A'..=b'Z' => Some(c - b'A'),
                b'a'..=b'z' => Some(c - b'a' + 26),
                b'0'..=b'9' => Some(c - b'0' + 52),
                b'-' => Some(62),
                b'_' => Some(63),
                _ => None,
            })
            .collect::<Option<Vec<u8>>>()?;
        Some(Bits { sextets, pos: 0 })
    }
    fn bit(&mut self) -> Option<bool> {
        let sextet = *self.sextets.get(self.pos / 6)?;
        let bit = sextet >> (5 - self.pos % 6) & 1 == 1;
        self.pos += 1;
        Some(bit)
    }
    fn read(&mut self, count: usize) -> Option<u64> {
        let mut value = 0u64;
        for _ in 0..count {
            value = value << 1 | u64::from(self.bit()?);
        }
        Some(value)
    }
    /// A Fibonacci-coded positive integer: set bits add 1, 2, 3, 5, 8, ... in order and a
    /// second consecutive 1 ends the code.
    fn fibonacci(&mut self) -> Option<u64> {
        let (mut a, mut b) = (1u64, 2u64);
        let (mut value, mut previous) = (0u64, false);
        for _ in 0..64 {
            let bit = self.bit()?;
            if bit && previous {
                return Some(value);
            }
            if bit {
                value = value.checked_add(a)?;
            }
            previous = bit;
            (a, b) = (b, a.checked_add(b)?);
        }
        None
    }
}

/// The section ids a GPP header lists, in order.
fn gpp_header_sections(header: &str) -> Option<Vec<u64>> {
    let mut bits = Bits::of(header)?;
    if bits.read(6)? != 3 || bits.read(6)? != 1 {
        return None;
    }
    let ranges = bits.read(12)?;
    let (mut ids, mut last) = (Vec::new(), 0u64);
    for _ in 0..ranges {
        if bits.bit()? {
            let start = last.checked_add(bits.fibonacci()?)?;
            let end = start.checked_add(bits.fibonacci()?)?;
            if end - start > 64 || ids.len() > 64 {
                return None;
            }
            ids.extend(start..=end);
            last = end;
        } else {
            last = last.checked_add(bits.fibonacci()?)?;
            ids.push(last);
        }
    }
    (ids.len() <= 64).then_some(ids)
}

/// Two-bit opt-out field: 1 is "opted out".
fn opted_out(bits: &mut Bits) -> Option<bool> {
    Some(bits.read(2)? == 1)
}

fn decode_us_section(id: u64, payload: &str) -> Option<UsOptOuts> {
    let core = payload.split('.').next()?;
    let mut bits = Bits::of(core)?;
    let version = bits.read(6)?;
    match id {
        GPP_USNAT => {
            if !(1..=2).contains(&version) {
                return None;
            }
            bits.read(12)?; // six notice fields
            Some(UsOptOuts {
                sale: opted_out(&mut bits)?,
                sharing: opted_out(&mut bits)?,
                targeted_advertising: opted_out(&mut bits)?,
            })
        }
        GPP_USFL => {
            if version != 1 {
                return None;
            }
            bits.read(6)?; // three notice fields
            Some(UsOptOuts {
                sale: opted_out(&mut bits)?,
                sharing: false,
                targeted_advertising: opted_out(&mut bits)?,
            })
        }
        _ => None,
    }
}

/// The section ids of `IABGPP_GppSID` (any separator between the numbers).
fn listed_sections(sid: &str) -> Vec<u64> {
    sid.split(|c: char| !c.is_ascii_digit())
        .filter(|part| !part.is_empty())
        .filter_map(|part| part.parse().ok())
        .collect()
}

/// The US sections `IABGPP_GppSID` lists (ids 6 to 27) and the opt-outs they record.
/// `None` when no US section is listed.
pub fn us_opt_outs(sid: Option<&str>, gpp_string: Option<&str>) -> Option<UsOptOuts> {
    let listed: Vec<u64> = listed_sections(sid?)
        .into_iter()
        .filter(|id| US_SECTIONS.contains(id))
        .collect();
    if listed.is_empty() {
        return None;
    }
    let mut parts = gpp_string.map(|text| text.split('~'));
    let header_ids = parts
        .as_mut()
        .and_then(|parts| parts.next())
        .and_then(gpp_header_sections);
    let payloads: Vec<&str> = parts.map(|parts| parts.collect()).unwrap_or_default();
    let mut result = UsOptOuts::default();
    for id in listed {
        let decoded = (id == GPP_USNAT || id == GPP_USFL)
            .then(|| {
                let index = header_ids
                    .as_ref()?
                    .iter()
                    .position(|section| *section == id)?;
                decode_us_section(id, payloads.get(index)?)
            })
            .flatten();
        result = result.merge(decoded.unwrap_or(UsOptOuts::EVERY));
    }
    Some(result)
}

// ------------------------------------------------------------------ derive

/// Derive the facets and Firebase consent types from the latest `consent.info`, the ATT
/// status and the active ads policy. `info` is `None` before the first `consent.info`.
pub fn derive(
    info: Option<&ConsentInfo>,
    att: AttStatus,
    policy: &AdsPolicy,
    inputs: &ConsentInputs,
) -> (ConsentStatus, ConsentMode) {
    let tcf = info.map(|info| &info.tcf);
    let purposes = tcf.and_then(|t| t.purpose_consents.as_deref());
    let vendors = tcf.and_then(|t| t.vendor_consents.as_deref());
    let us = info.and_then(|info| us_opt_outs(info.gpp.sid.as_deref(), info.gpp.string.as_deref()));
    let regime = if tcf.is_some_and(|t| t.gdpr_applies == Some(1)) {
        Regime::Gdpr
    } else if us.is_some() {
        Regime::UsState
    } else if info.is_some_and(|info| info.status == ConsentState::NotRequired) {
        Regime::None
    } else {
        Regime::Unknown
    };
    let child = policy.age_treatment == AgeTreatment::Child;
    let minor = child || policy.age_treatment == AgeTreatment::Teen;
    let google = google_vendor(vendors);
    let opts = us.unwrap_or_default();

    let analytics_allowed = match regime {
        Regime::Gdpr => all_purposes(purposes, &inputs.analytics_purposes),
        Regime::UsState | Regime::None => true,
        Regime::Unknown => false,
    };
    let crash_allowed = match inputs.crash_consent {
        CrashConsent::LegitimateInterest => true,
        CrashConsent::Consent => analytics_allowed,
    };
    let personalized = if minor {
        Personalized::Denied
    } else {
        match regime {
            Regime::Gdpr => {
                if all_purposes(purposes, &[1, 3, 4]) && google {
                    Personalized::Allowed
                } else {
                    Personalized::Denied
                }
            }
            Regime::UsState => {
                if opts.sale || opts.sharing || opts.targeted_advertising {
                    Personalized::Denied
                } else {
                    Personalized::Allowed
                }
            }
            Regime::None => Personalized::Allowed,
            Regime::Unknown => Personalized::Unknown,
        }
    };
    let ad_storage = !child
        && match regime {
            Regime::Gdpr => purpose_consented(purposes, 1) && google,
            Regime::UsState | Regime::None => true,
            Regime::Unknown => false,
        };
    let ad_user_data = !minor
        && match regime {
            Regime::Gdpr => all_purposes(purposes, &[1, 7]) && google,
            Regime::UsState => !(opts.sale || opts.sharing),
            Regime::None => true,
            Regime::Unknown => false,
        };
    let allow = |allowed: bool| {
        if allowed {
            AllowDeny::Allowed
        } else {
            AllowDeny::Denied
        }
    };
    let status = ConsentStatus {
        regime,
        consent: info.map_or(ConsentState::Unknown, |info| info.status),
        can_request_ads: info.is_some_and(|info| info.can_request_ads),
        personalized_ads: personalized,
        analytics: allow(analytics_allowed),
        crash: allow(crash_allowed),
        privacy_options_required: info.is_some_and(|info| info.privacy_options_required),
        att,
        ads_policy: *policy,
    };
    let mode = ConsentMode {
        analytics_storage: ConsentValue::of(analytics_allowed),
        ad_storage: ConsentValue::of(ad_storage),
        ad_user_data: ConsentValue::of(ad_user_data),
        ad_personalization: ConsentValue::of(personalized == Personalized::Allowed),
    };
    (status, mode)
}
