//! Tilings: a source's pieces, fetched by key as the sets drawing the source need them, then
//! decoded by jobs into patches, or into the samples of a time span, whose pages every set draws.
//! A piece keeps its fetched bytes together with what was decoded from them, until the cache
//! evicts it for its budget, least recently drawn first. Every set drawing
//! one source shares its tiling, so a piece one set fetched draws in another, and a set that
//! returns to a source finds what it drew before. Each set decodes for a stamp that identifies
//! what its decoding reads. A wanted key draws once it is decoded for that stamp. Until then its
//! nearest decoded ancestor is drawn as a placeholder, and so are the finer keys the set drew
//! before within it, and missing pieces are fetched, nearest first. So a set never draws less than
//! it did while what replaces it loads. A renewed piece is fetched again and draws what it holds
//! until the new bytes land. A piece renewed while its fetch is under way takes what that fetch
//! brings, then is fetched once more, so renewals faster than a fetch still land. A piece whose
//! fetch failed draws nothing and is fetched again once wanted after its [`Retry`]. A fetch for a
//! piece no set wants any more runs on while there is room, and gives its place to one a set wants
//! once [`REQUESTS`] are under way, so a view that moves on never waits behind where it was. A
//! decode does the same. Earth tiles and spans of a sampled field's history both use tilings.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::task::Waker;

use rustc_hash::{FxHashMap, FxHashSet};

use super::retry::Retry;
use super::{Key, ancestry};
use crate::data::{Patch, SpanCoverage};
use crate::derive::Jobs;
use crate::host::Request;
use crate::{Error, Pending};

/// The most fetches a tiling runs at once, and separately the most decodes.
const REQUESTS: usize = 8;

/// Counts every tiling's updates, so pieces of different tilings compare by when they last drew.
static UPDATES: AtomicU64 = AtomicU64::new(0);

/// How a source fetches a piece.
pub(crate) enum Requested {
    /// Fetch the bytes `request` returns.
    Fetch(Request),
    /// Not yet. The source must first fetch what locates the piece, such as an archive's
    /// directories.
    Wait,
    /// The source has no such piece, which draws nothing.
    Missing,
    /// What locates the piece failed to fetch. The piece draws nothing until `Retry`.
    Failed(Retry, Error),
}

/// The job decoding a piece's bytes: into a patch, or into the samples of a time span, which every
/// set shares.
pub(crate) enum Decoding {
    Job(Pending<Vec<u8>>),
    TimeSpan(Pending<Vec<u8>>),
}

/// Fetches and decodes a tiling's pieces.
pub(crate) trait Pieces<K: Key> {
    /// The coverage a time span must decode with. Vector tiles have no span.
    fn span_coverage(&self) -> Option<SpanCoverage> {
        None
    }
    /// How to fetch `key`.
    fn request(&mut self, key: K, jobs: &Jobs<'_>) -> Requested;

    /// Decodes `key`'s fetched `bytes`, which are never empty.
    fn decode(&self, key: K, bytes: &Arc<Vec<u8>>, jobs: &Jobs<'_>) -> Decoding;
}

/// What the cache asks of a tiling, whatever its keys, to keep every source within one budget.
pub(crate) trait Kept {
    /// Releases set `set`'s claim, so pieces no other set draws may be evicted.
    fn release(&mut self, set: u64);

    /// Bytes its pieces take: those fetched, and the patches decoded from them.
    fn bytes(&self) -> usize;

    /// Adds to `idle` each piece no set claims: when it last drew, and the bytes it takes.
    fn idle(&self, idle: &mut Vec<(u64, usize)>);

    /// Evicts the pieces no set claims that last drew at `drew` or before.
    fn evict(&mut self, drew: u64);
}

/// The result of an update. It lists each wanted key if decoded, else its nearest decoded
/// ancestor, and the finer keys drawn before within a wanted key still loading, each once.
pub(crate) struct Drawn<K> {
    pub(crate) keys: Vec<K>,
    /// Whether any wanted key shows a placeholder: an ancestor, finer keys, or nothing.
    pub(crate) standing_in: bool,
    /// Whether any wanted key draws nothing at all.
    pub(crate) bare: bool,
    /// Whether any wanted key is being fetched again, and draws what it held until it lands.
    pub(crate) renewing: bool,
    /// A failure to report: a piece that could not be fetched.
    pub(crate) failure: Option<Error>,
}

/// One set's claim on a tiling: the stamp it decodes for, the keys it drew at its last update, and
/// the keys it keeps. Those are the keys it draws, the keys it wants, and their ancestors, which
/// are drawn as placeholders.
struct Claim<K> {
    stamp: u64,
    drawn: Vec<K>,
    keys: FxHashSet<K>,
}

/// A fetched piece, with the patches decoded from it. Empty bytes mean the source has no such
/// piece, the fetch failed, or the bytes were decoded into `samples` or failed to.
struct Held {
    /// The samples of a time span, decoded once for every view, and their bytes.
    samples: Option<(crate::data::Samples, usize)>,
    bytes: Arc<Vec<u8>>,
    /// Each patch decoded from the bytes: the stamp it was decoded for, and the bytes it takes.
    decoded: Vec<(u64, Patch, usize)>,
    /// When the piece last drew, as a count of updates.
    used: u64,
    /// When its bytes landed, which changes when a renewal brings new bytes.
    landed: u64,
    /// A failed piece is fetched again after its retry. A time span keeps the failure while
    /// checking replacement bytes.
    failure: Option<(Retry, Error)>,
    checking: bool,
}

impl Held {
    fn new(bytes: Vec<u8>, tick: u64) -> Self {
        Self {
            bytes: Arc::new(bytes),
            samples: None,
            decoded: Vec::new(),
            used: tick,
            landed: tick,
            failure: None,
            checking: false,
        }
    }

    fn fail(&mut self, error: Error, waker: &Waker) {
        let retry = Retry::after(self.failure.as_ref().map(|(r, _)| *r), waker);
        self.failure = Some((retry, error));
        self.checking = false;
    }

    /// Bytes it takes: those fetched, and its decoded patches.
    fn size(&self) -> usize {
        self.bytes.len()
            + self.samples.as_ref().map_or(0, |(_, bytes)| *bytes)
            + self.decoded.iter().map(|(_, _, bytes)| bytes).sum::<usize>()
    }
}

/// A source's pieces: their fetched bytes, and the patches decoded from them for each decoding
/// stamp.
pub(crate) struct Tiling<K: Key> {
    held: FxHashMap<K, Held>,
    fetching: FxHashMap<K, Pending<Vec<u8>>>,
    /// Held pieces to fetch again once wanted. Each draws what it holds until the new bytes land.
    renewing: FxHashSet<K>,
    /// Pieces renewed while their fetch was under way. Each takes what that fetch brings, then is
    /// fetched once more.
    stale: FxHashSet<K>,
    /// Decodes in progress, by key and stamp.
    decoding: FxHashMap<(K, u64), DecodeJob>,
    /// Each drawing set's claim, by set.
    claims: FxHashMap<u64, Claim<K>>,
    /// The latest update, recording when each piece last drew.
    tick: u64,
}

/// A decode in progress: its result, and whether that is a time span's samples.
struct DecodeJob {
    span: bool,
    pending: Pending<Vec<u8>>,
}

impl<K: Key> Default for Tiling<K> {
    fn default() -> Tiling<K> {
        Tiling {
            held: FxHashMap::default(),
            fetching: FxHashMap::default(),
            renewing: FxHashSet::default(),
            stale: FxHashSet::default(),
            decoding: FxHashMap::default(),
            claims: FxHashMap::default(),
            tick: 0,
        }
    }
}

impl<K: Key> Tiling<K> {
    /// Updates the pieces for what set `set` wants, nearest first, decoding for `stamp`. Returns
    /// what the set draws.
    pub(crate) fn update(
        &mut self,
        set: u64,
        wanted: &[K],
        stamp: u64,
        pieces: &mut impl Pieces<K>,
        jobs: &Jobs<'_>,
    ) -> Drawn<K> {
        self.tick = UPDATES.fetch_add(1, Ordering::Relaxed) + 1;
        self.land(pieces.span_coverage(), jobs.waker());
        self.land_decodes(jobs.waker());
        // Decode wanted keys once fetched, and the fetched ancestors of keys still loading as
        // placeholders. Fetch the rest. A piece whose decode finishes at once draws at once.
        let mut decode: Vec<K> = Vec::new();
        for &key in wanted {
            if self.held.get(&key).is_some_and(|h| !h.checking && h.failure.as_ref().is_some_and(|(r, _)| r.due())) {
                self.renewing.insert(key);
            }
            if self.renewing.contains(&key) {
                self.fetch(key, (set, wanted), pieces, jobs);
            }
            if self.ready(key, stamp) {
                continue;
            }
            let held_up = ancestry(key).find(|k| self.held.contains_key(k));
            if let Some(k) = held_up
                && !self.ready(k, stamp)
                && !decode.contains(&k)
            {
                decode.push(k);
            }
            if !self.held.contains_key(&key) && !decode.contains(&key) {
                self.fetch(key, (set, wanted), pieces, jobs);
            }
        }
        for &key in &decode {
            self.decode(key, (set, stamp, &decode), pieces, jobs);
        }
        self.land_decodes(jobs.waker());
        // Wanted keys still loading: not yet decoded for the stamp, or being fetched again.
        let loading: FxHashSet<K> =
            wanted.iter().copied().filter(|&key| !self.ready(key, stamp) || self.renewing.contains(&key)).collect();
        // A key drawn before goes on drawing while a wanted key covering it loads: finer spans once
        // a trace draws coarser, finer tiles once the camera zooms out, and the spans of the frames
        // a newly whole bucket holds. Coarser keys already stand in as ancestors.
        let before = self.claims.get(&set).map(|claim| claim.drawn.as_slice()).unwrap_or_default();
        let mut drawn: Vec<K> = (before.iter().copied())
            .filter(|&old| self.ready(old, stamp) && ancestry(old).skip(1).any(|k| loading.contains(&k)))
            .collect();
        let kept = drawn.len();
        let (mut standing_in, mut bare) = (false, false);
        for &key in wanted {
            let stands = ancestry(key).find(|&k| self.ready(k, stamp));
            if let Some(stand) = stands
                && !drawn.contains(&stand)
            {
                drawn.push(stand);
            }
            standing_in |= stands != Some(key);
            bare |= stands.is_none() && !drawn[..kept].iter().any(|&old| ancestry(old).any(|k| k == key));
        }
        let renewing = wanted.iter().any(|key| self.renewing.contains(key));
        let tick = self.tick;
        for key in &drawn {
            if let Some(held) = self.held.get_mut(key) {
                held.used = tick;
            }
        }
        // The set keeps what it draws and wants, plus every ancestor of what it wants, which is
        // drawn as a placeholder while zooming. Each walk up stops where an earlier wanted key's
        // walk passed.
        let mut keys: FxHashSet<K> = drawn.iter().copied().collect();
        let mut walked: FxHashSet<K> = FxHashSet::default();
        for &key in wanted {
            for k in ancestry(key) {
                if !walked.insert(k) {
                    break;
                }
                keys.insert(k);
            }
        }
        self.claims.insert(set, Claim { stamp, drawn: drawn.clone(), keys });
        self.forget(set);
        let failure = wanted.iter().find_map(|key| self.held.get(key)?.failure.as_ref().map(|(_, e)| e.clone()));
        Drawn { keys: drawn, standing_in, bare, renewing, failure }
    }

    /// The patch decoded from `key` for `stamp`, once ready.
    pub(crate) fn decoded(&self, key: &K, stamp: u64) -> Option<&Patch> {
        let held = self.held.get(key)?;
        held.decoded.iter().find(|(decoded, ..)| *decoded == stamp).map(|(_, patch, _)| patch)
    }

    /// When `key`'s bytes landed: a set draws a piece again once this changes.
    pub(crate) fn landed(&self, key: &K) -> u64 {
        self.held.get(key).map_or(0, |held| held.landed)
    }

    /// The samples of time span `key`, once decoded.
    pub(crate) fn samples(&self, key: &K) -> Option<&crate::data::Samples> {
        self.held.get(key)?.samples.as_ref().map(|(s, _)| s)
    }

    /// Fetches and decodes in progress.
    pub(crate) fn under_way(&self) -> usize {
        self.fetching.len() + self.decoding.len()
    }

    /// Fetches the pieces `stale` accepts again once wanted, and every piece whose fetch failed,
    /// without waiting for its retry. Each draws what it holds until the new bytes land. A stale
    /// piece whose fetch is under way takes what it brings, which may be the old bytes, then is
    /// fetched once more.
    pub(crate) fn renew(&mut self, stale: impl Fn(&K) -> bool) {
        self.stale.extend(self.fetching.keys().filter(|key| stale(key)).copied());
        let renewed = self.held.iter().filter(|(key, held)| held.failure.is_some() || stale(key)).map(|(key, _)| *key);
        self.renewing.extend(renewed);
    }

    /// Whether `key` is decoded for `stamp`.
    fn ready(&self, key: K, stamp: u64) -> bool {
        self.samples(&key).is_some() || self.decoded(&key, stamp).is_some()
    }

    /// Collects finished fetches. A time span keeps its last failure until its replacement decodes
    /// successfully or arrives empty where gaps are allowed.
    fn land(&mut self, coverage: Option<SpanCoverage>, waker: &Waker) {
        let fetched: Vec<_> = self.fetching.iter().filter_map(|(key, p)| p.take().map(|r| (*key, r))).collect();
        for (key, result) in fetched {
            self.fetching.remove(&key);
            let renewed = self.renewing.remove(&key);
            let stale = self.stale.remove(&key);
            match result {
                Err(Error::Cancelled) => {
                    if renewed {
                        self.renewing.insert(key);
                    }
                }
                Err(error) => {
                    self.held.entry(key).or_insert_with(|| Held::new(Vec::new(), self.tick)).fail(error, waker);
                }
                Ok(bytes) => {
                    if renewed {
                        self.decoding.retain(|(k, _), _| *k != key);
                    }
                    let prior = self.held.get_mut(&key).and_then(|h| h.failure.take());
                    let held = self.hold(key, bytes);
                    if coverage.is_some() && !held.bytes.is_empty() {
                        held.failure = prior;
                        held.checking = held.failure.is_some();
                    } else if coverage == Some(SpanCoverage::Complete) {
                        held.failure = prior;
                        held.fail(Error::Io("an archived span is missing".into()), waker);
                    }
                    if stale {
                        self.renewing.insert(key);
                    }
                }
            }
        }
    }

    /// Collects finished decodes. A time span that fails to decode drops its bytes, so it draws
    /// nothing until fetched again after its retry, and is not decoded again meanwhile.
    fn land_decodes(&mut self, waker: &Waker) {
        let decoded: Vec<_> =
            self.decoding.iter().filter_map(|(at, job)| job.pending.take().map(|r| (*at, job.span, r))).collect();
        for ((key, stamp), span, result) in decoded {
            self.decoding.remove(&(key, stamp));
            let Some(held) = self.held.get_mut(&key) else {
                continue;
            };
            if span {
                let prepared = result.and_then(|bytes| {
                    crate::data::Samples::prepared_span(&bytes)
                        .map(|s| (s, bytes.len()))
                        .ok_or_else(|| Error::invalid("invalid prepared time span"))
                });
                match prepared {
                    Ok(samples) => {
                        held.samples = Some(samples);
                        held.bytes = Arc::default();
                        held.failure = None;
                        held.checking = false;
                    }
                    Err(Error::Cancelled) => {}
                    Err(error) => {
                        held.bytes = Arc::default();
                        held.fail(error, waker);
                    }
                }
            } else {
                let bytes = result.unwrap_or_default();
                held.decoded.push((stamp, Patch::from_bytes(&bytes).unwrap_or_default(), bytes.len()));
            }
        }
    }

    /// Starts fetching `key` for set `set`, which wants `wanted`. With [`REQUESTS`] fetches in
    /// progress, it takes the place of one for a piece that `set` no longer wants and no other set
    /// claims, and waits when there is none. Dropping a fetch's pending bytes stops the fetch.
    fn fetch(&mut self, key: K, (set, wanted): (u64, &[K]), pieces: &mut impl Pieces<K>, jobs: &Jobs<'_>) {
        if self.fetching.contains_key(&key) {
            return;
        }
        if self.fetching.len() >= REQUESTS {
            let others = |key: &K| self.claims.iter().any(|(&id, claim)| id != set && claim.keys.contains(key));
            let Some(left) = self.fetching.keys().copied().find(|key| !wanted.contains(key) && !others(key)) else {
                return;
            };
            self.fetching.remove(&left);
            // A piece renewed while that fetch ran is still to fetch again.
            if self.stale.remove(&left) {
                self.renewing.insert(left);
            }
        }
        match pieces.request(key, jobs) {
            Requested::Fetch(request) => {
                self.fetching.insert(key, jobs.fetch(&request));
            }
            Requested::Wait => {}
            Requested::Missing => {
                self.renewing.remove(&key);
                self.hold(key, Vec::new());
            }
            Requested::Failed(retry, error) => {
                self.renewing.remove(&key);
                self.hold(key, Vec::new()).failure = Some((retry, error));
            }
        }
    }

    /// Replaces a piece with its freshly fetched bytes.
    fn hold(&mut self, key: K, bytes: Vec<u8>) -> &mut Held {
        self.held.entry(key).insert_entry(Held::new(bytes, self.tick)).into_mut()
    }

    /// Starts decoding `key` for set `set`, which needs `needed` decoded for `stamp`. Empty bytes
    /// decode to an empty patch immediately. With [`REQUESTS`] decodes in progress, it takes the
    /// place of one that `set` no longer needs and no other set claims, and waits when there is
    /// none. Dropping a decode's pending bytes skips a job yet to start, and drops the result of
    /// one that runs.
    fn decode(&mut self, key: K, (set, stamp, needed): (u64, u64, &[K]), pieces: &impl Pieces<K>, jobs: &Jobs<'_>) {
        if self.decoding.contains_key(&(key, stamp)) {
            return;
        }
        let Some(held) = self.held.get(&key) else { return };
        if pieces.span_coverage() == Some(SpanCoverage::Complete) && held.failure.is_some() && !held.checking {
            return;
        }
        if !held.bytes.is_empty() && self.decoding.len() >= REQUESTS {
            let claimed = |(key, decoded): &(K, u64)| {
                (*decoded == stamp && needed.contains(key))
                    || (self.claims.iter())
                        .any(|(&id, claim)| id != set && claim.stamp == *decoded && claim.keys.contains(key))
            };
            let Some(left) = self.decoding.keys().copied().find(|at| !claimed(at)) else { return };
            self.decoding.remove(&left);
        }
        let held = self.held.get_mut(&key).expect("checked above");
        if held.bytes.is_empty() {
            held.decoded.push((stamp, Patch::new(), 0));
            return;
        }
        let (span, pending) = match pieces.decode(key, &held.bytes, jobs) {
            Decoding::Job(pending) => (false, pending),
            Decoding::TimeSpan(pending) => (true, pending),
        };
        self.decoding.insert((key, stamp), DecodeJob { span, pending });
    }

    /// Drops, from the pieces set `set` claims, the patches decoded for stamps none of their
    /// claims decodes for any more, as when a scene comes to draw other layers. A piece no set
    /// claims keeps its patches until it is evicted, so a set that returns finds them.
    fn forget(&mut self, set: u64) {
        let Some(claim) = self.claims.get(&set) else { return };
        for key in &claim.keys {
            let stamps = || self.claims.values().filter(|claim| claim.keys.contains(key)).map(|claim| claim.stamp);
            if let Some(held) = self.held.get_mut(key) {
                held.decoded.retain(|(stamp, ..)| stamps().any(|claimed| claimed == *stamp));
            }
        }
    }

    /// Whether any set claims `key`.
    fn claimed(&self, key: &K) -> bool {
        self.claims.values().any(|claim| claim.keys.contains(key))
    }
}

impl<K: Key> Kept for Tiling<K> {
    fn release(&mut self, set: u64) {
        self.claims.remove(&set);
    }

    fn bytes(&self) -> usize {
        self.held.values().map(Held::size).sum()
    }

    fn idle(&self, idle: &mut Vec<(u64, usize)>) {
        idle.extend(self.held.iter().filter(|(key, _)| !self.claimed(key)).map(|(_, held)| (held.used, held.size())));
    }

    fn evict(&mut self, drew: u64) {
        let (claims, renewing) = (&self.claims, &mut self.renewing);
        self.held.retain(|key, held| {
            let kept = held.used > drew || claims.values().any(|claim| claim.keys.contains(key));
            if !kept {
                renewing.remove(key);
            }
            kept
        });
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;
    use crate::gpu::work::Counters;
    use crate::tiles::Span;

    /// Pieces the source has: the rest wait.
    struct Served(FxHashSet<Span>);

    impl Pieces<Span> for Served {
        fn request(&mut self, key: Span, _: &Jobs<'_>) -> Requested {
            if self.0.contains(&key) { Requested::Fetch(Request::new(format!("{key:?}"))) } else { Requested::Wait }
        }

        fn decode(&self, _: Span, _: &Arc<Vec<u8>>, _: &Jobs<'_>) -> Decoding {
            Decoding::Job(Pending::ready(Ok(Patch::new().to_bytes())))
        }
    }

    /// Pieces whose decodes run as jobs that never finish, kept here.
    struct Slow<'a>(&'a Mutex<Vec<crate::pending::Resolver<Vec<u8>>>>);

    impl Pieces<Span> for Slow<'_> {
        fn request(&mut self, _: Span, _: &Jobs<'_>) -> Requested {
            Requested::Wait
        }

        fn decode(&self, _: Span, _: &Arc<Vec<u8>>, _: &Jobs<'_>) -> Decoding {
            let (pending, resolver) = Pending::new();
            self.0.lock().expect("unpoisoned").push(resolver);
            Decoding::Job(pending)
        }
    }

    #[test]
    fn failed_spans_keep_their_backoff_until_a_valid_replacement_lands() {
        struct Spans(SpanCoverage);
        impl Pieces<Span> for Spans {
            fn span_coverage(&self) -> Option<SpanCoverage> {
                Some(self.0)
            }
            fn request(&mut self, _: Span, _: &Jobs<'_>) -> Requested {
                Requested::Wait
            }
            fn decode(&self, _: Span, bytes: &Arc<Vec<u8>>, jobs: &Jobs<'_>) -> Decoding {
                let run = crate::data::Run { level: 0, entries: 0..1 };
                Decoding::TimeSpan(jobs.spawn(crate::host::Job::time_span("t", "v", &run, self.0, 1, bytes)))
            }
        }
        let (counters, errors) = (Counters::default(), Arc::new(Mutex::new(Vec::new())));
        let jobs = Jobs::new(None, Waker::noop(), &counters, &errors);
        let a = Span { level: 0, index: 0 };
        let b = Span { level: 0, index: 1 };
        for coverage in [SpanCoverage::Sparse, SpanCoverage::Complete] {
            let mut pieces = Spans(coverage);
            let mut tiling = Tiling::default();
            for failures in 1..=2 {
                tiling.fetching.insert(a, Pending::ready(Ok(vec![1])));
                tiling.land(Some(coverage), jobs.waker());
                assert_eq!(tiling.held[&a].checking, failures > 1);
                assert!(tiling.update(1, &[a], 0, &mut pieces, &jobs).failure.is_some());
                assert_eq!(tiling.held[&a].failure.as_ref().unwrap().0.failures(), failures);
                assert!(tiling.update(2, &[b], 0, &mut pieces, &jobs).failure.is_none());
            }
            let mut samples = crate::data::Samples::default();
            samples.append(&[0.], &crate::Values::from(vec![7.]), 1).unwrap();
            let valid = samples.span_bytes("t", "v", 1, &samples.runs());
            tiling.fetching.insert(a, Pending::ready(Ok(valid)));
            assert!(tiling.update(1, &[a], 0, &mut pieces, &jobs).failure.is_none());
            assert_eq!(tiling.samples(&a).unwrap().value(0, 0), Some(7.));

            // An empty replacement settles a sparse span and fails a complete one.
            tiling.fetching.insert(a, Pending::ready(Ok(vec![1])));
            assert!(tiling.update(1, &[a], 0, &mut pieces, &jobs).failure.is_some());
            tiling.fetching.insert(a, Pending::ready(Ok(Vec::new())));
            let empty = tiling.update(1, &[a], 0, &mut pieces, &jobs);
            match coverage {
                SpanCoverage::Sparse => assert!(empty.failure.is_none() && !empty.standing_in),
                SpanCoverage::Complete => {
                    assert!(empty.failure.is_some() && empty.standing_in);
                    assert_eq!(tiling.held[&a].failure.as_ref().unwrap().0.failures(), 2);
                }
            }
        }
    }

    #[test]
    fn a_set_draws_what_it_drew_until_what_replaces_it_lands() {
        let (counters, errors) = (Counters::default(), Arc::new(Mutex::new(Vec::new())));
        // Fetches land when the test lands them.
        let under_way: Arc<Mutex<Vec<crate::pending::Resolver<Vec<u8>>>>> = Arc::default();
        let fetch: crate::tiles::Fetch = {
            let under_way = under_way.clone();
            Arc::new(move |_: &Request| {
                let (pending, resolver) = Pending::new();
                under_way.lock().expect("unpoisoned").push(resolver);
                pending
            })
        };
        let land = || under_way.lock().expect("unpoisoned").drain(..).for_each(|r| r.resolve(Ok(vec![1])));
        let jobs = Jobs::new(None, Waker::noop(), &counters, &errors).fetching(Some(&fetch));
        let children: Vec<Span> = (0..8).map(|index| Span { level: 0, index }).collect();
        let parent = Span { level: 1, index: 0 };
        let mut served = Served(children.iter().copied().collect());
        let mut tiling = Tiling::default();
        // Fetched in one update, landed and decoded in the next.
        let update = |tiling: &mut Tiling<Span>, wanted: &[Span], served: &mut Served| {
            tiling.update(1, wanted, 0, served, &jobs);
            land();
            tiling.update(1, wanted, 0, served, &jobs)
        };
        let drawn = update(&mut tiling, &children, &mut served);
        assert_eq!((drawn.keys.len(), drawn.standing_in), (8, false));
        // Zoomed out, the children draw while their parent loads.
        let drawn = update(&mut tiling, &[parent], &mut served);
        assert_eq!((drawn.keys, drawn.standing_in, drawn.bare), (children, true, false));
        // Once the parent lands, it replaces them in one update.
        served.0.insert(parent);
        let drawn = update(&mut tiling, &[parent], &mut served);
        assert_eq!((drawn.keys, drawn.standing_in), (vec![parent], false));
        // A refresh draws the parent's bytes until it lands again.
        tiling.renew(|_| true);
        let drawn = tiling.update(1, &[parent], 0, &mut served, &jobs);
        assert_eq!((drawn.keys, drawn.renewing), (vec![parent], true));
        // Refreshed again while that fetch is under way, the fetch lands, then it is fetched once
        // more: refreshes faster than a fetch still land.
        let landed = tiling.landed(&parent);
        tiling.renew(|_| true);
        land();
        let drawn = tiling.update(1, &[parent], 0, &mut served, &jobs);
        assert!(tiling.landed(&parent) != landed && drawn.renewing, "landed, and fetched once more");
        land();
        let drawn = tiling.update(1, &[parent], 0, &mut served, &jobs);
        assert_eq!((drawn.keys, drawn.renewing), (vec![parent], false));
        // Once the set moves on from pieces whose fetches fill every place, a piece it wants takes
        // the place of one of them, whose fetch stops.
        let far: Vec<Span> = (8..=16).map(|index| Span { level: 0, index }).collect();
        served.0.extend(far.iter().copied());
        tiling.update(1, &far[..REQUESTS], 0, &mut served, &jobs);
        tiling.update(1, &far[REQUESTS..], 0, &mut served, &jobs);
        assert!(tiling.fetching.contains_key(&far[REQUESTS]) && tiling.fetching.len() == REQUESTS);
        let stopped = under_way.lock().expect("unpoisoned").iter().filter(|fetch| fetch.is_cancelled()).count();
        assert_eq!(stopped, 1, "the fetch left behind stops");
        // Decodes do the same.
        let decodes = Mutex::new(Vec::new());
        let held: Vec<Span> = (20..=28).map(|index| Span { level: 0, index }).collect();
        for &key in &held {
            tiling.hold(key, vec![1]);
        }
        tiling.update(1, &held[..REQUESTS], 0, &mut Slow(&decodes), &jobs);
        tiling.update(1, &held[REQUESTS..], 0, &mut Slow(&decodes), &jobs);
        assert!(tiling.decoding.contains_key(&(held[REQUESTS], 0)) && tiling.decoding.len() == REQUESTS);
        let stopped = decodes.lock().expect("unpoisoned").iter().filter(|decode| decode.is_cancelled()).count();
        assert_eq!(stopped, 1, "the decode left behind stops");
    }
}
