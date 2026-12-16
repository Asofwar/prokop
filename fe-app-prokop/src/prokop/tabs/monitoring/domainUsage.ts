interface Sample {
  id?: string;
  start?: string;
  metadata?: { sourceIP?: string; host?: string };
  chains?: string[];
  download?: number;
  upload?: number;
}
interface Row {
  host: string;
  path: string;
  rx: number;
  tx: number;
  last: number;
  flows: number;
}

// Keep identities until the window ends, even if a snapshot misses a flow.
export class DomainUsage {
  private seen = new Map<string, { rx: number; tx: number; row: Row }>();
  rows = new Map<string, Row>();
  until = 0;
  address = '';
  full = false;
  start(address: string, baseline: Sample[], now: number) {
    this.clear();
    this.address = address;
    this.until = now + 300000;
    this.observe(baseline, now, true);
  }
  clear() {
    this.rows.clear();
    this.seen.clear();
    this.address = '';
    this.until = 0;
    this.full = false;
  }
  observe(samples: Sample[], now: number, baseline = false) {
    if (!this.address || now >= this.until) return;
    for (const c of samples) {
      if (!c.id || c.metadata?.sourceIP !== this.address) continue;
      const id = JSON.stringify([c.id, c.start]);
      const rx = Math.max(0, Number(c.download) || 0),
        tx = Math.max(0, Number(c.upload) || 0);
      let prev = this.seen.get(id);
      if (!prev) {
        const host = (c.metadata.host || '').trim().toLowerCase().slice(0, 253);
        const path = (c.chains || []).slice(0, 8).join(' → ').slice(0, 256);
        const key = JSON.stringify([host, path]);
        const row = this.rows.get(key) || {
          host,
          path,
          rx: 0,
          tx: 0,
          last: now,
          flows: 0,
        };
        if (this.seen.size >= 1024 || (!row.flows && this.rows.size >= 128)) {
          this.full = true;
          continue;
        }
        this.rows.set(key, row);
        row.flows++;
        prev = { rx: baseline ? rx : 0, tx: baseline ? tx : 0, row };
        this.seen.set(id, prev);
      }
      // A repeated/out-of-order snapshot cannot undo a high-water mark.
      if (rx > prev.rx || tx > prev.tx) prev.row.last = now;
      prev.row.rx += Math.max(0, rx - prev.rx);
      prev.row.tx += Math.max(0, tx - prev.tx);
      prev.rx = Math.max(rx, prev.rx);
      prev.tx = Math.max(tx, prev.tx);
    }
  }
}
