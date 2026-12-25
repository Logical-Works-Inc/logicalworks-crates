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
- **The log is bounded** at 256 conflicts, twice what the store retains. The next conflict replaces it with one that
  holds the newest 128, so a rewrite never touches the records and is paid for by 128 appends.
- **A log that is not as the store left it is replaced**, from memory, by the next conflict: shorter, longer or gone.
  With no document on disk, or when a failed replace leaves it unknown which one is there, a conflict writes the
  document.
- **A failed conflict is taken back** from the log before the error is returned.
- **Opening changes nothing on disk.** Bytes after the last newline are an append a crash cut short: they are ignored,
  and the next conflict removes them. A line that has its newline and fails its check, or a missing number, is
  `Corrupt`. A log with no document is a deleted store's; it is ignored, and removed before a document is written again.
- **The document's format does not change.** It keeps its tag, and stores without a log open as before.

## Alternatives rejected

- Clear the log after the document is replaced, and compare counts at the open. A crash between the two steps then needs
  a rule. A restored or copied document whose count happens to fit would take another store's conflicts.
- A generation number in the document. An older version drops the field when it writes, and two copies of a store can
  hold the same number with different records.
- Fold a full log into the document. One conflict in 256 would again cost every record.
- The frames of `journal`. They are behind the `wire` feature, which this store does not need, and a person can read the
  document and this log with a text editor.
- One log for records too. It would serve applied writes as well, but it changes the document every release has read.

## Consequences

An applied write still costs the whole document. A copy or a move must take both files: the document alone opens with
every record, and without the conflicts since its last applied write. A version from before this record reads and writes
the document alone, so it does not show those conflicts, and once it writes, the log no longer counts. The same holds
for a document edited by hand. The open warns when it ignores a log that holds more than the document.

A damaged log refuses the open, as a damaged document does; removing the log opens the store with every record. If the
last newline is damaged, the last line reads as one a crash cut short. If a device refuses both a sync and the cut that
takes the line back, a reopen may count a conflict that was reported as failed. An applied write whose directory sync
fails may be found applied at the next open, as before.

## Correspondence

Refines, for `cas`, the whole-document replace of ADR 0044, and uses the replace of ADR 0105 for both files. Processes
are not fenced from each other, as before: that is the journal's work.

## Verification

`tests/it/sim_cas_conflict_log.rs` counts the bytes a conflict writes beside 2 and 5,000 records. It holds every crash
point of seeded histories to a reference model, every byte of an append included. It damages every byte of a log but
the last newline, and puts a log beside a copied, an edited and a recreated document. `cas::disk::tests` injects the sync
failures. No test cuts the power; the order of the syncs is by review.
