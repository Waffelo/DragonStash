# DragonStash embedded metadata v1

**Preferences → Storage & files → Write tags into files** is opt-in. Enabling
it checks existing downloads. Each verified download is tagged before the
next transfer; the end-of-sync pass picks up refreshed tags and interrupted
writes. **Write tags into file** explicitly includes selected imports. Use
**File metadata…** to compare the actual file with the library. JSON
sidecars are independent and are not proof that the file contains tags.

## Packet

Use UTF-8 XMP/RDF. Namespace `dragonstash` is
`urn:dragonstash:metadata:1.0#`. Incompatible changes require a new
namespace and a reader for old packets. All writers use `embed::Facts`.

| Field | Value |
|---|---|
| `dragonstash:Program` | `DragonStash` |
| `dragonstash:Tags` | `rdf:Bag` of `category:name`, sorted by category and name; split at the first colon |
| `dc:subject` | `rdf:Bag` of unqualified names for other readers, omitted when a foreign subject already exists |
| `dragonstash:PostId` | Decimal provider ID if known |
| `dragonstash:Source` | `https://e621.net/posts/{id}` for e621 |
| `dragonstash:OriginalChecksum` | Provider checksum before embedding, when available |

Do not export personal tags, notes, collection membership, account names or
credentials. Unknown provenance stays absent. Escape XML text. Replace the
DragonStash description, preserve unrelated metadata and never re-encode
media. `dragonstash:Tags` is authoritative for the embedded comparison.

| Format | Storage |
|---|---|
| PNG | `iTXt` with `XML:com.adobe.xmp` |
| JPEG | XMP `APP1` |
| WebP | RIFF `XMP ` chunk |
| GIF | `XMP DataXMP` application extension |
| MP4 | Adobe XMP UUID box |
| WebM | Segment-level Matroska SimpleTag `DRAGONSTASH_XMP` containing the packet |

Third-party keyword visibility varies, particularly for WebM. The reader
and writer handle files up to 128 MiB. Skip unsafe container layouts,
missing files, external content changes and files without exportable tags.
Skipped writes must remain retryable. Progress counts checked files, including
skips and already-current files; the completion count is actual writes.

## Integrity

Verify the indexed SHA-256 before replacing a file. Write a temporary
file beside it, preserve mode and modification time, sync and rename.
Update `media.sha256`, the embedded marker and matching `transfers.local_hash`
together. Keep the provider digest unchanged for verification and repair.
Reconcile an interrupted replacement only if the expected packet is present.
Test a second write, decoded media/frames, foreign metadata, tag refresh,
repair, and an imported file. Use only generated fixtures.
