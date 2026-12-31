"""Build three isolated comparison binaries from two Git snapshots."""

import argparse
import hashlib
import os
from pathlib import Path
import shutil
import subprocess
import sys


HERE = Path(__file__).resolve().parent
WINDOWS = sys.platform == "win32"
SUFFIX = ".exe" if WINDOWS else ""


def replace_once(text, old, new):
    if text.count(old) != 1:
        raise ValueError(f"measurement anchor is missing or ambiguous: {old}")
    return text.replace(old, new, 1)


def update(path, edit):
    path.write_text(edit(path.read_text(encoding="utf-8")), encoding="utf-8")


def instrument(source, mode):
    ledger = source / "src/services/ledger.rs"
    update(source / "build.rs", lambda text: replace_once(
        text, "fn main() {", 'fn main() {\n    println!("cargo:rerun-if-env-changed=ATELIER_ISSUE112_MEASUREMENT");',
    ))
    counter = """
static MEASURE_COMMITS: AtomicU64 = AtomicU64::new(0);
pub(crate) fn report_measurement() {
    eprintln!("issue112 receipt commits={}", MEASURE_COMMITS.load(Ordering::Relaxed));
}
"""
    update(ledger, lambda text: replace_once(text, "mod causal;", "mod causal;\n" + counter))
    update(source / "src/lib.rs", lambda text: replace_once(
        text, "        self.logger.finish_acceptance();",
        "        self.logger.finish_acceptance();\n        services::ledger::report_measurement();",
    ))
    increment = "MEASURE_COMMITS.fetch_add(1, Ordering::Relaxed);"
    if mode == "baseline":
        def count_baseline(text):
            text = replace_once(text, "                tx.commit()?;\n                Ok(())",
                                f"                tx.commit()?;\n                {increment}\n                Ok(())")
            text = replace_once(text, "        tx.commit()?;\n        Ok(())",
                                f"        tx.commit()?;\n        {increment}\n        Ok(())")
            for write in ("write_messages_tx(&db, r)", "insert_audit_tx(&db, r, None)"):
                text = replace_once(text, f"        {write}\n",
                                    f"        {write}?;\n        {increment}\n        Ok(())\n")
            return text
        update(ledger, count_baseline)
        return

    writer = source / "src/services/ledger/persistence.rs"
    update(writer, lambda text: replace_once(
        text, "    tx.commit()?;",
        "    tx.commit()?;\n    super::MEASURE_COMMITS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);",
    ))
    if mode == "group":
        def group_only(text):
            text = replace_once(text, "    Rejected(DeliveryRecord),",
                                "    Rejected(DeliveryRecord),\n    Progress(DeliveryRecord, Option<Payload>),")
            text = replace_once(text, "            Self::Rejected(record) => insert_audit_tx(db, record, None),",
                                """            Self::Rejected(record) => insert_audit_tx(db, record, None),
            Self::Progress(record, raw) => {
                db.execute(
                    "UPDATE messages SET status=?1,data=?2,updated_at=?3 WHERE message_id=?4",
                    params![status_str(record.status), encoded_data(record, raw.as_ref())?,
                            record.updated_at, record.message_id],
                )?;
                Ok(())
            }""")
            start = text.index("        let mut pending", text.index("pub(super) fn project("))
            end = text.index("\n    }", start)
            return text[:start] + "        self.commit(Write::Progress(record.clone(), raw.cloned()))" + text[end:]
        update(writer, group_only)


def run(repo, output, target, baseline, candidate, toolchain, modes, archives):
    output.mkdir(parents=True, exist_ok=True)
    cargo = ["cargo", *([f"+{toolchain}"] if toolchain else [])]
    rustc = ["rustc", *([f"+{toolchain}"] if toolchain else [])]
    binaries = set()
    for mode in modes:
        directory = output / mode
        directory.mkdir()
        source = directory / "source"
        source.mkdir()
        revision = baseline if mode == "baseline" else candidate
        if archives:
            archive = archives / (("baseline" if mode == "baseline" else "candidate") + ".tar")
        else:
            archive = directory / "source.tar"
            subprocess.run(["git", "archive", "-o", archive, revision], cwd=repo, check=True)
            revision = subprocess.check_output(["git", "rev-parse", revision], cwd=repo, text=True).strip()
        subprocess.run(["tar", "-xf", archive, "-C", source], check=True)
        instrument(source, mode)
        environment = {**os.environ, "ATELIER_ISSUE112_MEASUREMENT": f"{mode}:{revision}"}
        subprocess.run([*cargo, "build", "--locked", "--release", "--target-dir", target],
                       cwd=source, env=environment, check=True)
        release = target / "release"
        binary = Path(shutil.copy2(release / f"atelier-kernel{SUFFIX}", directory))
        digest = hashlib.sha256(binary.read_bytes()).hexdigest()
        if digest in binaries:
            raise RuntimeError(f"Cargo unexpectedly reused another profile's binary for {mode}")
        binaries.add(digest)
        (directory / "kernel.sha256").write_text(
            digest + "\n", encoding="utf-8",
        )
        (directory / "revision.txt").write_text(revision + "\n", encoding="utf-8")

    release = target / "release"
    peers = output / "peers"
    peers.mkdir()
    if WINDOWS:
        shutil.copy2(release / "atelier_client.dll", peers)
        shutil.copy2(release / "atelier_client.dll.lib", peers)
        native = "atelier_client.dll"
        link_options = []
    else:
        shutil.copy2(release / "libatelier_client.so", peers)
        native = "atelier_client"
        link_options = ["-C", "link-arg=-Wl,-rpath,$ORIGIN"]
    deps = release / "deps"
    serde = max(deps.glob("libserde_json-*.rlib"), key=lambda path: path.stat().st_mtime_ns)
    subprocess.run([
        *rustc, "--edition=2021", "-O", str(HERE / "peer.rs"),
        "--extern", f"serde_json={serde}", "-L", f"dependency={deps}", "-L", f"native={peers}",
        "-l", f"dylib={native}", *link_options, "-o", peers / f"peer{SUFFIX}",
    ], check=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--repo", type=Path, default=Path.cwd())
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--target", type=Path, help="Reuse an existing Cargo target directory.")
    parser.add_argument("--archives", type=Path, help="Use existing baseline.tar and candidate.tar from git archive.")
    parser.add_argument("--baseline", default="0a1cefc85e9bb8d8d1147af6f66189b112273dc9")
    parser.add_argument("--candidate", required=True)
    parser.add_argument("--toolchain")
    parser.add_argument("--modes", nargs="+", choices=["baseline", "group", "second"],
                        default=["baseline", "group", "second"])
    args = parser.parse_args()
    output = args.output.resolve()
    target = args.target.resolve() if args.target else output / "target"
    run(args.repo.resolve(), output, target, args.baseline, args.candidate, args.toolchain,
        args.modes, args.archives.resolve() if args.archives else None)
