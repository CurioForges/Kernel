"""Read the stopped benchmark databases and account for accepted rows pending import."""
import json
from pathlib import Path
import sqlite3
import sys


def counts(run):
    row = json.loads((run / "summary.json").read_text(encoding="utf-8"))
    with sqlite3.connect((run / "kernel.db").resolve().as_uri() + "?mode=ro", uri=True) as db:
        spool = (run / "kernel.db.log-spool.sqlite").resolve().as_uri() + "?mode=ro"
        db.execute("ATTACH DATABASE ? AS spool", (spool,))
        watermark = db.execute("""
            SELECT coalesce(max(last_seq),0) FROM kernel_log_import
            JOIN spool.log_spool_metadata USING(source_id)
        """).fetchone()[0]
        pending, workload = db.execute("""
            SELECT count(*), count(a.message_id)
            FROM spool.pending_logs p LEFT JOIN audit a
                ON a.message_id=json_extract(p.record, '$.causal.message_id')
            WHERE p.seq > ?
        """, (watermark,)).fetchone()
        row.update(pending=pending, accepted_logs=row["logs"] + pending,
                   workload_total=row["workload_logs"] + workload)
    starts, ends = [], []
    for file in run.glob("load-bench_*.json"):
        for plan, _, _, end, _ in json.loads(file.read_text(encoding="utf-8"))["rows"]:
            starts.append(plan)
            ends.append(end)
    row["elapsed_ms"] = (max(ends) - min(starts)) / 1000
    return row


if __name__ == "__main__":
    for directory in sys.argv[1:]:
        print(directory, json.dumps(counts(Path(directory))))
