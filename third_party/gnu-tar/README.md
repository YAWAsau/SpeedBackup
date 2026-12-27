# SpeedBackup v1725 GNU tar

The Android arm64 build uses the GNU tar 1.35.90 test release from
https://alpha.gnu.org/gnu/tar/tar-1.35.90.tar.xz
with SHA-256 f4f30f81ec8c4bbff32796253375b61f124fe5e2e9226411d64a80ae0e255f96.
The source bundle includes the pristine build kit, its file manifest,
the GPL license in kit/upstream/COPYING and the SpeedBackup patch.

Extract `kit.zip` in this directory to create `kit/`.
From this directory on Windows with Git, Python 3.12+, MSYS2 and NDK r30,
run the following command with the kit directory and a new output directory.

    python build.py kit out --jobs 12

See kit/README.md for build dependencies. The patch applies to a temporary
copy. The upstream create.c and extract.c hashes are checked before patching and the kit
verifies the remaining files before compiling. Run test.sh on Android as
root in a fresh scratch directory with the resulting binary named tar.

The create path saves immediate child metadata from existing stat results.
GNU tar calls ensure_slash on orig_file_name before dump_dir, so both walks
use the same prefix for exclusions. Only a changed directory mtime triggers
a second directory listing and metadata comparison. The snapshot budget is
16 MiB across active directories. An incomplete snapshot or failed recheck
retains the GNU tar warning. This does not provide an atomic filesystem
snapshot or detect every write after a file has been archived.

The private extraction hook is paired with the Rust launcher. Stock GNU
tar does not apply --owner/--group as extraction overrides. The patched
reader restores archive ownership by default in private mode and enables
normalization only after post-exec fscreate readback. It reports completion
over an inherited pipe. Only conventional same-UID regular trees qualify.
Other owners, links, special members or missing acknowledgements retain
full Android policy repair. The launcher also requires an empty pinned
directory, validated stream, child success and a matching one-use receipt.
Android checks the live root label and uniform file contexts, repairs cache
subtrees, and verifies each member's actual label with the source manifest.
