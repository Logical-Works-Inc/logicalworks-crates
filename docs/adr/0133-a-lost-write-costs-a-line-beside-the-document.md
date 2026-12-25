# ADR 0133: a lost write costs a line beside the record document, not the document

Status: **proposed**, 2026-12-25.

Stakeholders: the Director; every consumer that keeps shared records in `lgwks_runtime::cas::RecordStore`.
Concerns: a busy record does not make its store slow; no reported outcome is lost or counted twice after a crash; a store
a release wrote still opens.
Requirements: R10
Viewpoint: one process that writes a store of versioned records, and the files a crash at any step leaves for the next.
Elements and relations: `cas::RecordStore`; `cas/disk.rs` orders the writes, `cas/log.rs` holds the log's grammar,
`cas/file.rs` encodes the document; `lgwks_std::fs::replace` (ADR 0105) and `lgwks_std::hash::blake3` under both.

## Context

A store is one JSON document of every record and the last 128 conflicts. Each attempt is durable before it is reported,
so each lost write encoded and replaced the whole document, with two syncs. Measured with
`a_conflict_costs_the_same_at_any_record_count` on the code before this record: 400 conflicts wrote 139 MB beside 5,000
records and 5.7 MB beside 2. Under load a sweep of such stores ran past 300 seconds (#899).

## Decision

- **A conflict is a line in a second file**, `<document>.lgwks-conflicts`: the BLAKE3 of its JSON, the JSON and a
  newline, then one sync. The line holds what the document holds for a conflict, and its number in the store's history.
- **The log names its document.** Its first line holds the hash of the document it was started against. It counts only
  beside that very document.
- **One rename commits an applied write.** The new document holds the log's conflicts too. The same rename changes the
  hash, so it also retires the log. Nothing has to be cleared after it, and the next conflict replaces the retired log.
  A retired log is not read past its first line, so damage after that line refuses nothing.
- **The log is bounded** at 256 conflicts, twice what the store retains. The next conflict replaces it with one that
  holds the newest 128, so a rewrite never touches the records and is paid for by 128 appends.
- **A log that is not as the store left it is replaced**, from memory, by the next conflict. A store knows its log by
  its length and its last line, so a line only ever follows the line that same store wrote before it, and two holders
  of one path cannot make a log that the next open refuses.
- **A log is written only beside the document it names.** A store knows its document by the file's identity, length and
  modification time, which costs one open and no read. When they differ, when there is no document, or when a failed
  replace leaves it unknown which one is there, a conflict writes the document.
- **A replacement holds only conflicts already reported.** The new one is then appended like any other, at the price of
  a third sync. So whichever step fails, a whole log is left, and only an appended line ever has to be taken back. It
  is cut off before the error is returned.
- **A name with no room for the log's has no log.** The log's name is 16 bytes longer than the document's, and its
  replace takes 14 more. Where the filesystem refuses either as too long, a conflict writes the document, as before
  this record.
- **Opening changes nothing on disk.** The end of a log that does not check out is an append a crash left unfinished, as
  in any write-ahead log: a disk may keep the line's newline and not its first bytes. So bytes after the last newline,
  or a last line that fails its check, are dropped with a warning that names the file, and the next conflict removes
  them. A line before the last that fails its check, a first line that does, and a missing number are `Corrupt`. A log
  with no document is a deleted store's; it is ignored, and removed before a document is written again.
- **The document's format does not change.** It keeps its tag, and stores without a log open as before.

## Alternatives rejected

- Clear the log after the document is replaced, and compare counts at the open. A crash between the two steps then needs
  a rule. A restored or copied document whose count happens to fit would take another store's conflicts.
- A generation number in the document. An older version drops the field when it writes, and two copies of a store can
  hold the same number with different records.
- Replace a log with the new conflict already in it. A directory sync that then fails leaves a refused line to cut off,
  and the cut leaves a log one conflict short of a full ring, which the next open would refuse.
- Fold a full log into the document. One conflict in 256 would again cost every record.
- The frames of `journal`. They are behind the `wire` feature, which this store does not need, and a person can read the
  document and this log with a text editor.
- One log for records too. It would serve applied writes as well, but it changes the document every release has read.

## Consequences

An applied write still costs the whole document. A copy or a move must take both files: the document alone opens with
every record, and without the conflicts since its last applied write. A version from before this record reads and writes
the document alone, so it does not show those conflicts, and once it writes, the log no longer counts. The same holds
for a document edited by hand with no store open; under a live store, its next attempt replaces the edit. The open warns
whenever it finds a log started against another document. It does so after an ordinary applied write too: what the log
holds is not read, so the open cannot tell the two apart.

Where names end at 255 bytes, a document name past 225 bytes has no log, and there a conflict still costs every record.

A log that counts and is damaged before its last line refuses the open, as a damaged document does; without it the store
opens with every record. Damage in the last line reads as an unfinished append, so it costs that one conflict, reported
or not, and a warning. Without the newline before it the last two lines read as one, and both are dropped. The log just
after a replace at the bound has little to spare: it holds the newest 128 and at most the one appended next. Damage that
takes it below 128 leaves less than a full ring, and it is refused.

Where a file has no identity or no modification time, each conflict writes the document. A change that leaves all three
values equal is not seen. A file system may give a freed file number out again at once, so a second holder that replaces
the document twice can cause that. So can an edit in place that keeps the length and falls in the same clock tick or
restores the time. Every conflict since the last applied write is then missing at the next open, which succeeds. If a
device refuses both a sync and the cut that takes the line back, a reopen may count a conflict that was reported as
failed. A write of the document whose directory sync fails may be found at the next open, as before.

## Correspondence

Refines, for `cas`, the whole-document replace of ADR 0044, and uses the replace of ADR 0105 for both files. Processes
are not fenced from each other, as before: that is the journal's work.

## Verification

`tests/it/sim_cas_conflict_log.rs` counts the bytes a conflict writes beside 2 and 5,000 records. It holds every crash
point of seeded histories to a reference model, every byte of an append included. It damages every byte of a log and of
a retired one, tears holes in the last line, and puts a log beside a copied, an edited and a recreated document. It
rewrites the document under a live store, and runs two holders of one path in seeded turns. It takes document names of
225 to 241 bytes. `cas::disk::tests` makes the device refuse a store's replace or sync, at the log's bound and after a
lost log. No test cuts the power; the order of the syncs is by review.
