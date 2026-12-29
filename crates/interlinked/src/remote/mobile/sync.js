export function applyUpdates(catalog, events) {
  for (const event of events) {
    if (event.kind === "snapshot") {
      catalog.sessions = new Map(event.snapshot.threads.map((t) => [t.id, t]));
      catalog.projects = new Map(event.snapshot.projects.map((p) => [p.id, p]));
    } else if (event.kind === "thread.updated")
      catalog.sessions.set(event.thread.id, event.thread);
    else if (event.kind === "project.updated")
      catalog.projects.set(event.project.id, event.project);
    else if (event.kind === "thread.removed")
      catalog.sessions.delete(event.threadId);
    else if (event.kind === "project.removed")
      catalog.projects.delete(event.projectId);
  }
}

export function mergePage(items, latest) {
  const start = latest[0]?.ordinal;
  return [
    ...items.filter(
      (i) => i.ordinal < start && !latest.some((j) => j.id === i.id),
    ),
    ...latest,
  ];
}

export async function http(path, options = {}) {
  const response = await fetch(path, {
    signal: AbortSignal.timeout(30000),
    ...options,
    headers: { Authorization: "Bearer " + localStorage.access },
    cache: "no-store",
    redirect: "error",
  });
  if (!response.ok)
    throw Object.assign(new Error("Request failed (" + response.status + ")"), {
      status: response.status,
    });
  return response.status === 204 ? null : response.json();
}

export async function pair(code) {
  const token = code.trim().split("#token=").at(-1).replaceAll(" ", "");
  if (!/^[a-f0-9]{64}$/.test(token) && !/^[0-9]{12}$/.test(token))
    throw Error("Enter the 12-digit code or paste the pairing link.");
  const body = new URLSearchParams({
    grant_type: "urn:ietf:params:oauth:grant-type:token-exchange",
    subject_token: token,
    subject_token_type: "urn:t3:params:oauth:token-type:environment-bootstrap",
    requested_token_type: "urn:ietf:params:oauth:token-type:access_token",
  });
  const result = await http("/oauth/token", { method: "POST", body }).catch(
    (error) => {
      if (error.status === 401)
        throw Error(
          "Check the pairing code. If it expired or you tried five times, start pairing again on your computer.",
        );
      throw error;
    },
  );
  localStorage.access = result.access_token;
}

export class Connection {
  pending = new Map();
  generation = 0;
  backoff = 500;
  constructor(state, ready, report) {
    this.state = state;
    this.ready = ready;
    this.report = report;
  }
  disconnect() {
    this.generation++;
    clearTimeout(this.timer);
    clearInterval(this.heartbeat);
    this.socket?.close();
    this.socket = null;
    for (const p of this.pending.values()) {
      clearTimeout(p.timer);
      if (p.resolve)
        p.reject(Error("Connection lost. Check the Session before retrying."));
    }
    this.pending.clear();
  }
  retry() {
    this.disconnect();
    this.state("Reconnecting");
    this.timer = setTimeout(() => this.connect(), this.backoff);
    this.backoff = Math.min(this.backoff * 2, 15000);
  }
  async connect() {
    this.disconnect();
    const generation = this.generation;
    this.state("Connecting");
    try {
      const grant = await http("/api/auth/session");
      if (generation !== this.generation) return;
      if (!grant.authenticated) {
        this.state("Pair");
        return;
      }
      const { ticket } = await http("/api/auth/websocket-ticket", {
        method: "POST",
      });
      if (generation !== this.generation) return;
      const ws = (this.socket = new WebSocket(
        "/ws?wsTicket=" + ticket + "&orchestrationProtocol=2",
      ));
      this.timer = setTimeout(() => this.retry(), 15000);
      ws.onclose = () => {
        if (ws === this.socket) this.retry();
      };
      ws.onopen = () => {
        if (ws !== this.socket) return;
        clearTimeout(this.timer);
        this.backoff = 500;
        let last = Date.now();
        this.heartbeat = setInterval(() => {
          if (Date.now() - last > 30000 || ws.readyState !== 1) this.retry();
          else ws.send(JSON.stringify({ _tag: "Ping" }));
        }, 10000);
        ws.onmessage = (e) => {
          if (ws !== this.socket) return;
          last = Date.now();
          const frame = JSON.parse(e.data);
          const p = this.pending.get(frame.requestId);
          if (!p) return;
          if (frame._tag === "Chunk") {
            p.each?.(frame.values);
            return;
          }
          clearTimeout(p.timer);
          this.pending.delete(frame.requestId);
          if (frame.exit?._tag === "Success") p.resolve?.(frame.exit.value);
          else
            (p.reject ?? this.report)(
              Object.assign(
                Error(
                  frame.exit?.cause?.[0]?.error?.message || "Request rejected",
                ),
                { rejected: true },
              ),
            );
        };
        this.ready(grant);
      };
    } catch {
      if (generation === this.generation) this.retry();
    }
  }
  request(tag, payload, handler) {
    if (this.socket?.readyState !== 1) throw Error("Wait for reconnection.");
    const id = crypto.randomUUID();
    const frame = JSON.stringify({ _tag: "Request", id, tag, payload });
    if (new Blob([frame]).size > 512 * 1024) throw Error("Request too large.");
    this.socket.send(frame);
    this.pending.set(id, handler);
    return id;
  }
  call(tag, payload = {}) {
    return new Promise((resolve, reject) => {
      const handler = { resolve, reject };
      const id = this.request(tag, payload, handler);
      handler.timer = setTimeout(() => {
        this.pending.delete(id);
        reject(Error("No confirmation. Check the Session before retrying."));
      }, 60000);
    });
  }
  subscribe(tag, payload, each, reject) {
    const requestId = this.request(tag, payload, { each, reject });
    return () => {
      if (this.pending.delete(requestId) && this.socket?.readyState === 1)
        this.socket.send(JSON.stringify({ _tag: "Interrupt", requestId }));
    };
  }
}
