# The formula of a disk image

aqr-disk has no module: the formula of a disk image is its bytes cut into pieces, the root a
concatenation of slices of the files' contents and of the rest. It is the same whatever file
system the files are of (aqr-iso's ISO 9660 and UDF, …) and whatever partition it is on. This
document tells what the streams hold, for whoever reads or recompresses the formula.

## Streams

| stream | class | content | what |
|---|---|---|---|
| 0 | `raw` | yes | the contents of the first file of kind `Unknown` (empty where there is none) |
| 1 | `disk/rest` | no | the rest of the image: the partition tables, the file systems' own structures (descriptors, directories, file entries), the padding of blocks, what no file points at |
| 2… | `raw`, `disk/{kind}`, `disk/{format}` | yes | the contents of each other file, a stream each: those of kind `Unknown` first, then those of each other kind, the kinds in the order of their first file |
| last | `disk/rest` | no | zeros, as many as the longest run of zeros of the rest but 1 MiB at most (where the rest has a run of 256 bytes or more) |

The rest is its pieces one after another, in the order of the image, but its runs of 256 zeros
or more: each run is a slice of the stream of zeros (several, of 1 MiB each but the last, where
it is longer), so a rest piece is a concatenation of slices of the two streams where it has runs.
The stream of zeros is of the class of the rest, so the archive puts it after the rest. The runs
taken are 2/3 of the image at most, the shortest first (the longer ones left in the rest): the
formula then holds a third of the image, so its work stays within the spec's bound (F57) where
its output counts for nothing too, as a container's disk under the container's chunks.

A content stream is a file's contents as they are (its pieces in their order, those of
contiguous extents one), recompressed in turn by whoever takes the formula (aqr-compress, by the
kind of the stream). Where the file is one piece, the root takes all of its stream, a slice. Where it is several, the
root takes each from an application of several outputs ([`aqr_formula::Of::Node`]: a Split
instruction of all of the stream, into its pieces), each in its place in the image; the stream
is still one content, recompressed as a whole.

Where the image is mapped (aqr-compress's input, known to `aqr_formula::store`), a file of one
piece shares its bytes rather than copying them; those of several pieces are copied, put
together. The streams of a class are merged as the archive is written (`Formula::merged`), in
the order of their indices, the class where its first stream is: the archive holds a stream of
each class, of its files in the order of their first pieces in the image, as if the streams were
made so.

## Files stored compressed

A file of LZNT1's (`Compressed::Lznt1`) is as a WOF file of no chunk table: its units (holes of
zeros in the data, no bytes) rebuilt by aqr-lznt1's `lznt1-recons`.

A file of WOF's (`Compressed::Wof`) is its data, a content stream as any file's, of its kind by
its name. Its compressed bytes (the chunk table, then the chunks) are the outputs of applications
of aqr-lzx's module `lzx-recons` (LZX) or aqr-xpress's `xpress-recons` (XPRESS4K, 8K, 16K; their
FORMAT.md), each of 32 MiB of data at most, of streams of chunks one after another (of XPRESS, of 8
MiB at most each): the first keeping the chunk table before its chunks (a stream of class
`disk/kept`), its data a slice of the file's stream, its record and index streams of the
module's. Split as any file's bytes
into its pieces where it is in several.

## Pieces *(encoder)*

`aqr_disk::files` reads the volumes of the disk (the image, or the virtual disk of its container:
see "Containers") (all of it, then each partition of its table but one at its start) with the file systems
given, the first that starts a volume taking it,
into files and their extents in bytes of the image (of a container, where it holds the blocks of
the disk's extents; blocks it does not hold are no part of any file). `aqr_disk::pieces` lays them out: extents
within the image, sorted by where they start (the longest first, then of the lowest rank), each
taken where it starts at or after the end of the one taken before, and the bytes between them
the rest. A file's pieces are those of its extents taken, in the order of its extents. An image
whose file systems give no extent has no formula.

## Containers

The virtual disk is what readers read (an `Image`: each read puts its bytes together from the
block table, the blocks not allocated zeros); the files' extents are taken where the container
holds them, and the block tables and headers are the rest. Written from the published
descriptions: Microsoft's VHD specification and [MS-VHDX] (dynamic disks), VMware's Virtual Disk
Format 1.1 (a hosted sparse extent), QEMU's `qcow2.txt` (versions 2 and 3), libyal's notes on VDI
and on EWF. A fixed VHD and a flat VMDK extent are a plain disk.

- **UDIF** (`.dmg`, `dmg`): the `koly` trailer, the property list's `mish` block tables. An image
  of raw chunks and zeros only (UDRO, UDRW) is a container; one of compressed chunks is parsed
  for aqr-compress, whose formula rebuilds its zlib, bzip2 and LZFSE chunks from the disk.
- **Compressed chunks of other containers**: a qcow2 image's compressed clusters (raw DEFLATE,
  `container::qcow2_chunks`), a streamOptimized VMDK extent's grains (`container::vmdk_stream_chunks`:
  its markers, zlib streams) and an EnCase image's segment file (EWF-E01, `ewf`: its sections, the
  tables' chunks, zlib streams or raw) are chunks for aqr-compress (`chunked`), each file by
  itself; a qcow2's compressed clusters read as zeros as a container.

## Partition tables and volumes

GPT (of 512- or 4096-byte sectors; the primary header, its checksums not checked), else MBR (its
four entries, and the logical partitions of the extended ones' chains of EBRs; a table any of
whose entries is not one, as a volume's boot sector, is none), else APM (of the block size of the
driver descriptor, or 512 bytes; the map itself and free space are no partitions). The types are
not looked at: a volume is known by its file system's own bytes.

The volumes are all of the image, then each partition (but one starting at the image's start, as
a hybrid ISO image's own are), cut at the image's end; the first file system that starts one
reads it. A partition's files are found along with all of the image's: of extents of several
file systems, the first starting where it does is taken ("Pieces").

## Files stored compressed: limits

The applications hold their data whole, so a WOF file is cut into applications of 32 MiB of data
at most, its XPRESS streams of 8 MiB at most (the split of XPRESS takes about 6 bytes a byte). A file stored compressed and not taken apart is
its compressed bytes, of kind compressed whatever its name.

## Design notes

- The runs of zeros of the rest (free space, the unused parts of inode tables and bitmaps) are
  slices of a stream of zeros: on ext4 images of `mkfs.ext4 -d` (`/usr/share`, 1.15 GB; `doc` and
  `man` twice, 419 MB) the archive is 0.17% and 0.40% smaller (the stream of the rest 487.3 ->
  18.1 MB and 234.8 -> 9.2 MB), and less is spilled and resident. Runs of 64 bytes or more did a
  little worse (more nodes), as did 4096 (the runs within the file systems' structures kept).
- Files of the same contents in one image taking the first one's stream (rather than a stream
  each) made the archive larger (+0.33% of 25.6 MB, +0.37% of 48.7 MB): the archive stores the
  same contents once already (an image with `doc` and `man` twice archives 0.2% larger than with
  them once).
- The contents of each kind in the order of (extension, name, size) rather than of the image
  changed the archive by a few bytes: the order of the image has files of a directory together,
  as the archiver's own order (by extension) gains nothing over it either.
- Streams of 32 MiB of XPRESS took the heap to 2.31 GB, over the budget's 2.00: applications of one
  stream of 8 MiB each (399.7 MB archived on the 854.6 MB sample) are what fits, as more
  applications leave fewer of the files' own formulas within the description's bound.
- A file in pieces that overlaps a piece before it is left in the rest, and the file's contents
  are those taken.

