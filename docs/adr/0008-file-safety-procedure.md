# ADR 0008 — File-safety procedure: how a finished artifact becomes a user file

**Status:** accepted (2026-09-08)
**Owner:** workstream C (`crates/do-fs`)

## Context

The one failure this project cannot recover from is destroying a user's original, or
replacing a good file with a truncated one. Every other bug is an inconvenience. The
procedure below is therefore written once, in `do_fs::writer::commit`, and used by every
path that produces a file — there is no second way to write output.

Two properties have to hold **at every point** in the procedure, including every early
return, every I/O error and every panic:

1. **The source file is never modified and never removed.** Not on success, not on failure,
   not under any collision policy.
2. **An existing destination is either the old file or the new file.** Never a partial one,
   and never absent.

## Decision

### 1. Preflight is a separate, pure step that blocks before any work starts

`do_fs::preflight` evaluates the whole planned batch against the rules below and returns a
report. `batch_start` and the UI's preflight dialog call **the same function with the same
arguments**, so what the user was shown is what runs; a second, independent path would drift.

| Rule                                  | Severity | Why                                                                     |
| ------------------------------------- | -------- | ----------------------------------------------------------------------- |
| duplicate planned names               | error    | two sources writing one destination silently loses one                  |
| reserved Windows device name          | error    | `CON.jpg`, `NUL`, `LPT1.png` — unopenable, and confusing when it fails  |
| case-insensitive collision            | error    | `Photo.jpg` and `photo.jpg` are one file on NTFS/APFS                   |
| trailing dot or space                 | error    | Win32 strips them, so the file is not the name that was shown           |
| name longer than 255 characters       | error    | the filesystem's own component limit                                    |
| path longer than 259 characters       | info     | works, through the extended-length form; other programs may not open it |
| Unicode normalisation hazard          | info     | macOS re-normalises, so the name may come back looking different        |
| source == destination                 | error    | the output would replace its own input                                  |
| traversal / outside a root            | error    | authorisation (§2)                                                      |
| symlink in the path                   | error    | a link inside a root can point anywhere (opt-in to follow)              |
| output inside a _recursive_ scan root | error    | the batch would consume its own output on the next scan                 |
| not enough free space                 | error    | the estimate and its basis are both shown, never a bare number          |

Severity is deliberately split. An `error` blocks the item; an `info` is a statement of fact
the user may act on. Nothing in this table is silently "fixed".

### 2. Authorisation is by canonical path, and re-checked at use time

`PathAuthority` holds the canonical paths the user actually chose (picker results,
drag-and-drop payloads, scan roots). A path is authorised iff its canonical form is a
registered source or a descendant of a registered root. Canonicalisation is what defeats
`..`, because `C:\ok\..\..\Windows\x` canonicalises outside every root.

Two refinements that matter:

- **Reads are re-authorised at use time**, not only at registration time, so a source that
  was replaced by a symlink in between is still refused.
- **Writes may name directories that do not exist yet.** Hierarchy-preserving output mirrors
  the source tree, so the first file of a new subtree names an uncreated directory;
  requiring it to exist would fail the whole batch. The deepest existing ancestor is
  canonicalised and the missing tail re-joined, and **every re-joined component must be a
  plain name** — a `..` hidden in the missing tail is refused, so this cannot be used to
  climb out of the root the caller then checks the result against.

Symlinks are rejected by default. Following them is an explicit opt-in, because a link
inside a registered root is a way to make an authorised path point at an unauthorised file.

Long paths work because the authority hands the writer a **canonicalised** destination, and
on Windows `std::fs::canonicalize` returns the extended-length (`\\?\`) form. That is why
the preflight `path_too_long` row is an `info` and not an `error`, and it is covered by a
test that actually writes to a path over the legacy limit and reads it back.

### 3. The commit procedure

The worker has already produced a **complete** encoded artifact in the session scratch
directory — nothing is ever encoded straight to the destination. Then, in order:

1. **Refuse `source == destination`** (by canonical identity, not string equality).
2. **Create the temp file `.do-tmp-<uuid>` in the destination directory.** Not in scratch,
   not in `%TEMP%`: step 8 must be a rename _within one volume_, because a cross-volume
   rename is a copy that can fail half way. This is also what makes the "temp on the
   destination volume" property observable — the test asserts the temp file's parent.
3. **Stream the artifact into the temp file**, hashing as it goes, checking the cancellation
   flag between 256 KiB chunks.
4. **`fsync` the temp file** (`File::sync_all`). Renaming a file the OS has not been told to
   persist would survive a clean shutdown but not a power loss. A test with a recording sink
   asserts that `sync` ran _after the last byte_ and before the rename.
5. **Verify, three ways.** The streamed digest equals the encoder's; the on-disk length
   equals the expected length; and the bytes are **read back from disk** and hashed again.
   The read-back is the only one of the three that can catch a lying filesystem or a
   truncating sink.
6. **Optionally set the modification time**, so the rename carries it over. Only mtime:
   portable Rust cannot set a creation or access time, and the UI says so rather than
   implying it preserves everything.
7. **Re-check the collision.** The destination may have appeared since preflight — another
   program, or the user, or an earlier item of this same batch. This is the overwrite race,
   and it is resolved here rather than at preflight time because preflight's answer is
   minutes old:
   - `Skip` → skip, reporting `collision_destination_exists`;
   - `Rename` → pick the next free name (and refuse if _that_ is the source);
   - `Backup` → move the existing file aside first, remembering where;
   - `Overwrite` → proceed (and `batch_start` has already refused the batch unless the user
     confirmed the explicit list).
8. **`std::fs::rename(temp, dest)`** — `MoveFileExW` with `MOVEFILE_REPLACE_EXISTING` on
   Windows, `rename(2)` on Unix. Both replace the directory entry atomically _within a
   filesystem_: a concurrent reader sees the old file or the new one. If the rename fails and
   a backup was taken, the backup is moved back, so the user is never left with neither file.

Every early exit removes the temp file through an RAII guard, so a panic cleans up too. The
temp name is a fixed, recognisable prefix, so a killed process leaves something the sweeper
can identify rather than a plausible-looking output.

### 4. What the procedure deliberately does not do

- **It never copies the source to the destination.** "Only keep smaller" that decides against
  writing writes _nothing_; producing a `.webp` that contains JPEG bytes would be a file
  whose contents do not match its name, which is worse than skipping.
- **It never moves the artifact out of scratch.** The artifact is copied, so a failed commit
  can be retried without re-encoding.
- **It never deletes the source**, under any policy — asserted across the whole
  cross-product of {Skip, Rename, Overwrite, Backup} × {clean, pre-existing destination,
  disk-full mid-write, cancelled mid-write}.
- **It never reports success it did not verify.** A verification failure is
  `VerificationFailed` with the mismatch in the detail, and the existing destination is
  byte-identical to what it was.

### 5. Disk-full and other I/O failures are tested with a fake sink, not a full disk

`Sink`/`SinkFactory` abstract the destination bytes so a test can inject
`StorageFull`, `PermissionDenied` or a short write at an exact offset. `StorageFull` maps to
`ErrorCode::DiskFull` with a message that says nothing was changed, because that is the
question the user has.

## Consequences

- Writing an output costs one extra full read of the artifact (the read-back verification)
  and one `fsync`. On a 150 KiB WebP that is irrelevant; on a 400 MB TIFF it is a second or
  two, and it is the second that makes "verified" mean something. It is not optional.
- The destination directory must be writable for the temp file, which is the same
  requirement as writing the output, so this adds no new failure mode.
- `Rename`/`Backup` name selection happens twice (preflight and commit), and the two can
  disagree if the directory changed in between. Commit wins, and the result reports the path
  that was actually written.
- Because the temp file lives in the destination directory, a batch interrupted by a power
  loss can leave `.do-tmp-*` files next to the outputs. They are recognisable by prefix and
  are never mistaken for outputs.

## Evidence

`cargo test -p do-fs` — 56 tests, covering every row of the preflight table, every collision
policy, the fsync ordering, the read-back verification, the overwrite race, cancellation
mid-write, disk-full mid-write, mtime preservation, a path over the legacy Windows limit,
non-ASCII destination names (precomposed, decomposed, CJK, Cyrillic, emoji), and the
never-delete-source cross-product.
