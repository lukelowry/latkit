//! A recording writer's session ([`RecordingSession`]).
//!
//! A session's own steps run a few times a second at most, so they are `#[inline]`: each host
//! compiles them at its own optimization level. The worker module builds the rest of the library
//! for speed, and these steps for size.

use super::{
    Appended, Archive, LiveCheckpoint, LiveCoverage, LiveField, LiveIndex, Recording, counter, counters, decimals, same,
};
use crate::data::{Name, Patch};
use crate::{Error, Result};

/// What one listener takes of a recording's batches, and what its reader holds of them.
#[derive(Clone, Default, PartialEq, Debug, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
pub struct LiveTaker {
    /// The fields it takes, each a table and a field. Every field without them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub names: Option<Vec<(Name, Name)>>,
    /// The files its reader holds of those it takes, in ascending order. Without them and with
    /// `names`, its reader follows the fields from a checkpoint of the batches before. With
    /// neither, its reader holds every field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub held: Option<Vec<u32>>,
}

/// What a taker takes of the next batch.
struct Taken {
    /// Its files in ascending order, or every field.
    files: Option<Vec<u32>>,
    /// The files among them its reader does not hold, which come as heads.
    heads: Vec<u32>,
}

/// One step of a recording's writer.
#[derive(Clone, Debug, serde::Deserialize, schemars::JsonSchema)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum RecordingCommand {
    /// Appends batch `seq` from the bytes beside the command, and answers each taker's packet.
    Append {
        /// The batch's number, in decimal.
        seq: String,
        /// Who takes the batches from this one on, when that changed.
        #[serde(default)]
        takers: Option<Vec<LiveTaker>>,
    },
    /// Answers the head as it stands: its dataset, and the checkpoint that opens it again.
    Capture,
    /// Pins the spans completed since the last publication, or with `final`, every entry.
    Archive {
        /// Whether the recording ends with this archive.
        #[serde(rename = "final")]
        terminal: bool,
    },
    /// Answers the next pinned spans that fit `bytes` together, at most eight.
    Next {
        /// The room the host reserved for them.
        bytes: u64,
    },
    /// Answers what publishes the pinned spans, once the store holds them.
    Publish,
    /// Drops the pinned spans.
    Unpin,
    /// Answers a checkpoint of the head and the index that names it. Answers nothing when the
    /// store's checkpoint already holds the last batch and all that is archived.
    Checkpoint,
    /// Answers the index that ends the recording at the last batch.
    End,
    /// The store holds the index last answered.
    Adopt,
}

/// What the host reads of a command's answer.
#[derive(Default, Debug, serde::Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RecordingReply {
    /// Whether an append completed a span the archive can store.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ready: Option<bool>,
    /// The recording's fields in file order, after an append some joined with.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fields: Option<Vec<LiveField>>,
    /// The takers as they stand, after an append that changed what their readers hold.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub takers: Option<Vec<LiveTaker>>,
    /// The checkpoint that opens a captured head, as JSON.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
    /// An upper bound on the bytes of the next pinned span, or 0 after the last. Absent from an
    /// archive that pinned nothing.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_bytes: Option<u64>,
}

/// A command's answer: what the host reads, then what it stores, in this order.
#[derive(Default, Debug)]
pub struct RecordingAnswer {
    /// What the host reads.
    pub reply: RecordingReply,
    /// Each taker's packet of an appended batch, in the takers' order.
    pub packets: Vec<Vec<u8>>,
    /// A captured head's dataset.
    pub bytes: Option<Vec<u8>>,
    /// Files to put in the store, each a path and its bytes, in any order.
    pub files: Vec<(String, Vec<u8>)>,
    /// Documents to publish once the files are stored, in order.
    pub publish: Vec<(String, Vec<u8>)>,
    /// `live.json` to publish last. The host then sends [`RecordingCommand::Adopt`].
    pub index: Option<Vec<u8>>,
}

/// A recording writer's session: its recording beside the index its store holds. The session
/// decides what the writer stores and publishes, in which order, and what each listener takes of a
/// batch. Its host performs the writes and tells the session once the store holds them, so a host
/// needs no knowledge of the files, and a store may be as slow as it likes.
///
/// Every answer lists files to put, then documents to publish, then `live.json`. The host adopts
/// the index once the store holds it, which releases the entries it published. A session opened
/// again takes the last publication from the index, so nothing a store committed is lost with it.
pub struct RecordingSession {
    recording: Recording,
    /// `live.json` as the store holds it.
    index: LiveIndex,
    /// The index last answered, which the store holds once adopted.
    offered: Option<LiveIndex>,
    /// The pinned spans, and what the store holds once it has them.
    archive: Option<(Archive, LiveCoverage)>,
    takers: Vec<LiveTaker>,
    /// What each taker takes of the next batch, until the takers or the fields change.
    plan: Option<Vec<Taken>>,
}

impl LiveTaker {
    #[inline]
    fn taken(&self, recording: &Recording) -> Taken {
        if self.names.is_none() && self.held.is_none() {
            return Taken { files: None, heads: Vec::new() };
        }
        let fields = &recording.head.fields;
        let mut files: Vec<u32> = match &self.names {
            Some(names) => (names.iter())
                .filter_map(|(table, field)| recording.slot(table, field).ok())
                .map(|at| fields[at].file)
                .collect(),
            None => fields.iter().map(|field| field.file).collect(),
        };
        files.sort_unstable();
        files.dedup();
        let heads = match &self.held {
            Some(held) => files.iter().copied().filter(|file| !held.contains(file)).collect(),
            None => Vec::new(),
        };
        Taken { files: Some(files), heads }
    }
}

impl Appended<'_> {
    /// Encodes the batch for one reader: the fields `files` names, in ascending order, or every
    /// field, each as its entries since the batch before. A field the batch brings whole, or one
    /// `heads` names, comes as its head. Every packet carries the batch's number, including one in
    /// which none of its fields gained frames.
    pub fn encode_fields(&self, files: Option<&[u32]>, heads: &[u32]) -> Vec<u8> {
        let mut out = crate::wire::Out::default();
        out.bytes(b"LR05");
        out.u64(self.head.seq);
        for (field, &since) in self.head.fields.iter().zip(&self.since) {
            if files.is_some_and(|files| files.binary_search(&field.file).is_err()) {
                continue;
            }
            let since = since.filter(|_| heads.binary_search(&field.file).is_err());
            self.head.write_section(&mut out, field, since);
        }
        out.0
    }
}

impl RecordingSession {
    /// Opens the session of the recording `index` describes, the bytes of its `live.json`, from
    /// the dataset in `base`: the one its checkpoint names, or the one `at` describes, the JSON of
    /// a head captured since.
    #[inline]
    pub fn open(base: &[u8], index: &[u8], at: Option<&str>) -> Result<Self> {
        let index = LiveIndex::read(index)?;
        let at = at.map(LiveCheckpoint::from_json).transpose()?;
        let recording = Recording::open(base, &index, at.as_ref())?;
        let mut session = Self { recording, index, offered: None, archive: None, takers: Vec::new(), plan: None };
        session.cover()?;
        Ok(session)
    }

    /// The name of the recording's dataset.
    pub fn name(&self) -> String {
        self.recording.head.head.name().to_string()
    }

    /// Runs `command`, with `input` the bytes beside it, and answers what its host does next.
    #[inline]
    pub fn run(&mut self, command: RecordingCommand, input: Option<&[u8]>) -> Result<RecordingAnswer> {
        let mut answer = RecordingAnswer::default();
        match command {
            RecordingCommand::Append { seq, takers } => self.append(&seq, takers, input, &mut answer)?,
            RecordingCommand::Capture => {
                answer.bytes = Some(self.recording.snapshot().to_bytes());
                let at = self.recording.checkpoint("");
                answer.reply.at = Some(serde_json::to_string(&at).expect("a checkpoint"));
            }
            RecordingCommand::Archive { terminal } => {
                let mut archive = self.recording.archive(terminal);
                let coverage = LiveCoverage {
                    seq: archive.head.seq.to_string(),
                    archived: decimals(archive.ends.iter()),
                    finished: terminal,
                };
                self.archive = None;
                if terminal || !same(&coverage.archived, &self.index.published.archived) {
                    // `live.json` lists a field before its first span is written.
                    if self.index.fields.len() != self.recording.field_count() {
                        self.offer(self.index.clone(), &mut answer);
                    }
                    answer.reply.next_bytes = Some(archive.next_bytes() as u64);
                    self.archive = Some((archive, coverage));
                }
            }
            RecordingCommand::Next { bytes } => {
                let (archive, _) = self.archive.as_mut().ok_or_else(lost)?;
                let (mut size, mut next) = (0u64, archive.next_bytes() as u64);
                while next != 0 && next <= bytes.saturating_sub(size) && answer.files.len() < 8 {
                    let Some((path, file)) = archive.next() else { break };
                    size += file.len() as u64;
                    answer.files.push((format!("{}/{path}", self.index.recording), file));
                    next = archive.next_bytes() as u64;
                }
                if answer.files.is_empty() || size > bytes {
                    return Err(Error::Io("invalid archive group reservation".into()));
                }
                answer.reply.next_bytes = Some(next);
            }
            RecordingCommand::Publish => {
                let (archive, coverage) = self.archive.take().ok_or_else(lost)?;
                let mut index = self.index.clone();
                if coverage.finished {
                    let path = format!("{}/final.latk", index.recording);
                    answer.files.push((path.clone(), archive.head.base_bytes()));
                    answer.publish.push(("frames.json".into(), archive.head.manifest(&path, &index.url).into_bytes()));
                    index.checkpoint = LiveCheckpoint {
                        seq: coverage.seq.clone(),
                        archived: coverage.archived.clone(),
                        finished: true,
                        ..archive.head.checkpoint(path)
                    };
                }
                index.published = coverage;
                self.offer(index, &mut answer);
            }
            RecordingCommand::Unpin => self.archive = None,
            RecordingCommand::Checkpoint => {
                let (head, last) = (&self.recording.head, &self.index.checkpoint);
                let stored = last.seq == head.seq.to_string() && same(&last.archived, &self.index.published.archived);
                if !self.index.published.finished && !stored {
                    // Each archived end only grows: their sum changes whenever coverage changes at
                    // this batch.
                    let entries: u128 = head.fields.iter().flat_map(|field| field.archived).map(u128::from).sum();
                    let path = format!("{}/checkpoints/{}-{entries}.latk", self.index.recording, head.seq);
                    answer.files.push((path.clone(), head.snapshot().to_bytes()));
                    let index = LiveIndex { checkpoint: head.checkpoint(path), ..self.index.clone() };
                    self.offer(index, &mut answer);
                }
            }
            RecordingCommand::End => {
                let seq = self.recording.head.seq.to_string();
                match &self.index.ending {
                    None => self.offer(LiveIndex { ending: Some(seq), ..self.index.clone() }, &mut answer),
                    Some(ending) if *ending == seq => {}
                    Some(_) => {
                        return Err(Error::invalid("append the batches through the end of the recording again first"));
                    }
                }
            }
            RecordingCommand::Adopt => {
                self.index = self.offered.take().ok_or_else(|| Error::invalid("no index was answered to adopt"))?;
                self.cover()?;
            }
        }
        Ok(answer)
    }

    #[inline]
    fn append(
        &mut self,
        seq: &str,
        takers: Option<Vec<LiveTaker>>,
        input: Option<&[u8]>,
        answer: &mut RecordingAnswer,
    ) -> Result<()> {
        let seq = counter(seq)?;
        if self.index.ending.as_deref().map(counter).transpose()?.is_some_and(|ending| seq > ending) {
            return Err(Error::invalid("the recording was finished"));
        }
        let patch = Patch::from_bytes(input.ok_or_else(|| Error::invalid("an append carries its batch"))?)?;
        if let Some(mut takers) = takers {
            for held in takers.iter_mut().filter_map(|taker| taker.held.as_mut()) {
                held.sort_unstable();
            }
            (self.takers, self.plan) = (takers, None);
        }
        let Appended { since, known, .. } = self.recording.append(seq, patch)?;
        if self.recording.field_count() != known {
            // Each field that joined comes as its head to the takers that take it.
            self.plan = None;
            answer.reply.fields = Some(self.recording.fields());
        }
        let recording = &self.recording;
        let plan = self.plan.get_or_insert_with(|| self.takers.iter().map(|taker| taker.taken(recording)).collect());
        let batch = Appended { head: &recording.head, since, known };
        let mut whole: Option<Vec<u8>> = None;
        let mut changed = false;
        for (taker, taken) in self.takers.iter_mut().zip(plan.iter()) {
            let Some(files) = &taken.files else {
                answer.packets.push(whole.get_or_insert_with(|| batch.encode()).clone());
                continue;
            };
            answer.packets.push(batch.encode_fields(Some(files), &taken.heads));
            // Its reader now holds these fields, or with no names, every field.
            let settled = taker.names.is_some()
                && taken.heads.is_empty()
                && taker.held.as_ref().is_some_and(|held| held.len() == files.len());
            if !settled {
                taker.held = taker.names.is_some().then(|| files.clone());
                changed = true;
            }
        }
        if changed {
            self.plan = None;
            answer.reply.takers = Some(self.takers.clone());
        }
        // A session opened behind the last publication releases what each batch holds of it.
        self.cover()?;
        answer.reply.ready = Some(self.recording.has_spans());
        Ok(())
    }

    /// Answers `index`, listing the fields so far, as the next `live.json`.
    #[inline]
    fn offer(&mut self, mut index: LiveIndex, answer: &mut RecordingAnswer) {
        index.fields = self.recording.fields();
        answer.index = Some(index.to_bytes());
        self.offered = Some(index);
    }

    /// Releases the entries the store holds that the head still has: those of the last
    /// publication, which a head opened from an earlier checkpoint, or behind the publication,
    /// has yet to take whole.
    #[inline]
    fn cover(&mut self) -> Result<()> {
        let published = &self.index.published;
        let ends = counters(&published.archived)?;
        let head = &mut self.recording.head;
        let news = head.fields.iter().any(|field| {
            ends.get(field.file as usize).is_some_and(|row| row.iter().zip(&field.archived).any(|(to, from)| to > from))
        });
        if news || (published.finished && !head.finished) {
            head.publish(counter(&published.seq)?.max(head.published), &ends, published.finished)?;
        }
        Ok(())
    }
}

fn lost() -> Error {
    Error::Io("the pinned archive was lost".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Data, Ids, Table};
    use std::collections::BTreeMap;

    /// Runs `command` and does what the answer asks of the store, as a host does.
    fn run(
        session: &mut RecordingSession,
        store: &mut BTreeMap<String, Vec<u8>>,
        command: RecordingCommand,
        input: Option<&[u8]>,
    ) -> RecordingAnswer {
        let mut answer = session.run(command, input).unwrap();
        store.extend(answer.files.drain(..).chain(answer.publish.drain(..)));
        if let Some(index) = answer.index.take() {
            store.insert("live.json".into(), index);
            session.run(RecordingCommand::Adopt, None).unwrap();
        }
        answer
    }

    fn archive(session: &mut RecordingSession, store: &mut BTreeMap<String, Vec<u8>>, terminal: bool) {
        let mut next = run(session, store, RecordingCommand::Archive { terminal }, None).reply.next_bytes;
        while next.is_some_and(|bytes| bytes > 0) {
            next = run(session, store, RecordingCommand::Next { bytes: 1 << 20 }, None).reply.next_bytes;
        }
        if next.is_some() {
            run(session, store, RecordingCommand::Publish, None);
        }
    }

    #[test]
    fn a_session_orders_its_store_and_one_opened_again_takes_the_last_publication() {
        let grid = Data::new("grid");
        grid.apply(Patch::new().axis("time", "s").replace(Table::new("Bus", Ids::count(1)))).unwrap();
        let base = grid.snapshot().to_bytes();
        let index = LiveIndex::new("run", Some(8), 1 << 20).unwrap();
        let mut store = BTreeMap::from([("live.json".to_string(), index.to_bytes())]);
        let mut session = RecordingSession::open(&base, &index.to_bytes(), None).unwrap();
        assert_eq!(session.name(), "grid");

        let at: Vec<f64> = (0..12).map(f64::from).collect();
        let batch = Patch::new().append("Bus", at.clone(), [("v", at)]).to_bytes();
        let voltage = LiveTaker { names: Some(vec![("Bus".into(), "v".into())]), held: None };
        let append = RecordingCommand::Append { seq: "1".into(), takers: Some(vec![LiveTaker::default(), voltage]) };
        let appended = run(&mut session, &mut store, append, Some(&batch));
        assert_eq!(appended.packets.len(), 2, "each taker has its packet");
        assert_eq!(appended.packets[0], appended.packets[1], "a field that joins comes as its head to both");
        assert_eq!(appended.reply.takers.unwrap()[1].held, Some(vec![0]), "its reader now holds the field");
        assert_eq!((appended.reply.fields.unwrap().len(), appended.reply.ready), (1, Some(true)));

        // A second batch arrives and a head is captured while the first archive is being stored.
        let pinned = run(&mut session, &mut store, RecordingCommand::Archive { terminal: false }, None);
        assert!(pinned.reply.next_bytes.is_some_and(|bytes| bytes > 0));
        let at: Vec<f64> = (12..20).map(f64::from).collect();
        let second = Patch::new().append("Bus", at.clone(), [("v", at)]).to_bytes();
        let append = RecordingCommand::Append { seq: "2".into(), takers: None };
        assert_eq!(run(&mut session, &mut store, append, Some(&second)).packets.len(), 2, "the takers stay");
        let captured = run(&mut session, &mut store, RecordingCommand::Capture, None);
        run(&mut session, &mut store, RecordingCommand::Next { bytes: 1 << 20 }, None);
        run(&mut session, &mut store, RecordingCommand::Publish, None);
        let stored = LiveIndex::read(&store["live.json"]).unwrap();
        assert_eq!((stored.fields.len(), stored.published.seq.as_str()), (1, "1"));
        assert_eq!(stored.published.archived[0][0], "8");
        assert!(store.contains_key("run/0/0/0.latk"));

        // The captured head is past the published batch. Offered as that batch's, the publication
        // is stale. A session opened from the head releases what the store holds all the same.
        let (base, at) = (captured.bytes.unwrap(), captured.reply.at.unwrap());
        let mut head = Recording::open(&base, &stored, Some(&LiveCheckpoint::from_json(&at).unwrap())).unwrap();
        assert!(head.publish(1, &counters(&stored.published.archived).unwrap(), false).is_err());
        let again = RecordingSession::open(&base, &store["live.json"], Some(&at)).unwrap();
        assert_eq!(again.recording.archived(), session.recording.archived());

        run(&mut session, &mut store, RecordingCommand::Checkpoint, None);
        let checkpoint = LiveIndex::read(&store["live.json"]).unwrap().checkpoint;
        assert_eq!(checkpoint.data, "run/checkpoints/2-8.latk");
        let rewritten = run(&mut session, &mut store, RecordingCommand::Checkpoint, None).files.len();
        assert_eq!(rewritten, 0, "a checkpoint the store holds is not written again");
        let resumed = RecordingSession::open(&store[&checkpoint.data], &store["live.json"], None).unwrap();
        assert_eq!(resumed.recording.checkpoint(""), session.recording.checkpoint(""));

        run(&mut session, &mut store, RecordingCommand::End, None);
        let late = RecordingCommand::Append { seq: "3".into(), takers: None };
        assert!(session.run(late, Some(&batch)).is_err(), "an ended recording takes no batch");
        archive(&mut session, &mut store, true);
        let ended = LiveIndex::read(&store["live.json"]).unwrap();
        assert_eq!((ended.ending.as_deref(), ended.published.finished), (Some("2"), true));
        assert_eq!(ended.checkpoint.data, "run/final.latk");
        assert!(store.contains_key("frames.json") && store.contains_key("run/final.latk"));
    }
}
