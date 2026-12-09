# aqr-pdb

PDB files (the MSF 7.00 container of Microsoft's debugging information, as `link.exe` and
`lld-link` write them) rebuilt bit for bit from streams the archive compresses better: the
container (`pdb-msf`), the modules' symbols and C13 lines (`pdb-symbols`), the type records of
TPI and IPI with their hash streams (`pdb-types`) and the global and public symbols' hash streams
(GSI and PSI, `pdb-globals`) from the symbol records. `FORMAT.md` specifies the modules, and how
they work.

aqr-compress takes PDB files whose modules' symbols are 512 KiB or more, whose TPI and IPI streams
are 64 KiB or more, or whose GSI and PSI streams are 64 KiB or more: below that, the modules'
blocks cost more than they save. The other streams are scanned as content (record
inference finds the section contributions, hashes and the like).

Written from public descriptions of the MSF container and of CodeView's records (LLVM's
documentation of the PDB format); no code of LLVM, Microsoft's `microsoft-pdb` or other PDB
readers was read.

```sh
cargo run --release -p aqr-pdb --example aqr-pdb-check -- FILE_OR_DIR...   # containers and symbols rebuilt, inputs under zstd
```

## Results

On an M4, 2026-11-02 (`corpus/`, not in git): `uniform.pdb`, a Rust program's release build by
`lld-link` (54.3 MB); Rust's `std` for x86_64-pc-windows-msvc (5.9 MB); and 12 PDBs of Windows
11's DLLs from Microsoft's symbol server (0.3 to 83.4 MB), of which `combase.pdb` holds type
records. Through `aqr` (level mid), each file alone, the TPI and IPI streams coded by field
(`pdb-types`, 2026-11-10):

| | before | with aqr-pdb | xz -9 |
|---|---|---|---|
| `uniform.pdb` | 14.95 MB | 6.38 MB (-57.3%) | 9.73 MB |
| `std` | 1.116 MB | 0.729 MB (-34.7%) | 0.817 MB |
| `combase.pdb` | 12.54 MB | 9.42 MB (-24.9%) | 9.63 MB |
| `windows.ui.fileexplorer.pdb` | 842 KB | 816 KB (-3.1%) | 649 KB |
| `DwmSceneI.pdb` | 491 KB | 459 KB (-6.4%) | 424 KB |

The 9 other PDBs of Windows (public symbols) and two of .NET are kept as before.

`pdb-globals` (2026-12-09, on a Windows PC, 13 public PDBs of Windows 11 from Microsoft's symbol
server): through `aqr` (level mid, each file alone) before -> with the GSI and PSI streams derived,
measured by a stand-in (the file with those streams zeroed, formula taken as it is; the module's
block, about 4 KB, to add):

| | before | with `pdb-globals` |
|---|---|---|
| `kernel32.pdb` (1.06 MB) | 166.2 KB | 139.2 KB (-16.3%) |
| `ntdll.pdb` | 342.8 KB | 306.1 KB (-10.7%) |
| `user32.pdb` | 174.0 KB | 150.2 KB (-13.7%) |
| `crypt32.pdb` | 273.5 KB | 240.8 KB (-12.0%) |
| `urlmon.pdb` | 327.6 KB | 275.7 KB (-15.9%) |
| `win32kfull.pdb` | 513.9 KB | 443.5 KB (-13.7%) |
| `d3d11.pdb` | 529.6 KB | 448.1 KB (-15.4%) |
| `shell32.pdb` | 2.058 MB | 1.705 MB (-17.1%) |
| `kernelbase.pdb` | 2.430 MB | 1.714 MB (-29.5%) |
| `Windows.Storage.pdb` | 3.586 MB | 2.684 MB (-25.2%) |
| `mshtml.pdb` | 4.570 MB | 3.143 MB (-31.2%) |
| `ole32.pdb` | 4.001 MB | 3.790 MB (-5.3%) |
| `combase.pdb` (83.4 MB) | 12.53 MB | 12.18 MB (-2.9%) |

The module derives `Windows.Storage.pdb`'s 1.23 MB of GSI and PSI (from 19.9 MB of symbol
records) in about 50 ms natively, `kernel32.pdb`'s in 0.5 ms. Compressing `Windows.Storage.pdb`
takes 0.69 -> 1.13 thread seconds (the file was not taken apart before), `mshtml.pdb` 1.23 -> 1.15;
heap peaks 62 -> 60 MB and 183 -> 110 MB.

| (before -> with, 10 threads) | compressing | testing |
|---|---|---|
| `uniform.pdb` | 101 -> 56 MB/s | 1347 -> 544 MB/s |
| `combase.pdb` | 100 -> 113 MB/s | 1813 -> 1305 MB/s |
| `std` | 45 MB/s | 898 MB/s |

Peak memory compressing `uniform.pdb` 331 -> 473 MB, testing 136 MB. The modules' blocks are
4.5 KB (`pdb-msf`) and 7.0 KB (`pdb-symbols`).

## Tests

```sh
cargo rt -p aqr-pdb
```

- `tests/pdb.rs`: the four modules' round trips and the records kept as they are.

## Left

- **Type records.** Kinds with no layout (`LF_VFTABLE`, labels, 16-bit kinds, the old forms) are
  kept whole; the 8 bytes some compilers write after a function id's name (310 KB in
  `combase.pdb`, a hash) are kept; names (1.1 MB of `combase.pdb`'s 4.5 MB of types) are text as
  they are; type indices (0.9 MB) are only transformed; hash-stream adjusters (none seen) keep a
  stream's hashes.
- **Global symbols and the like.** The symbol records themselves (the publics' names, flags and
  addresses by field; their hashes follow from them, `pdb-globals`), the file checksums of C13
  lines, the DBI stream's section contributions; FPO and OMAP.
- **Windows' public PDBs.** The symbol records are now most of them (`kernel32.pdb` 98.7 of the
  173 KB left under zstd -3) and the DBI stream.
- **Managed code.** The records of .NET's PDBs of the MSF container.
- **Record lengths.** Where they follow from the fields (inline sites, ends).
