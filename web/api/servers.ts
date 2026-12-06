// Vercel function: GET /api/servers -> [{ name, url }] from the DATSTRIKE_SERVERS env var, a JSON
// array like [{"name":"EU (Frankfurt)","url":"wss://datstrike-eu.fly.dev"}]. Invalid entries are
// dropped; a malformed variable yields an empty list and a logged error, never a 500 with details.
export interface ServerEntry { name: string; url: string }

export function parseServers(raw: string | undefined): ServerEntry[] {
  if (!raw) return [];
  let v: unknown;
  try {
    v = JSON.parse(raw);
  } catch {
    console.error("DATSTRIKE_SERVERS is not valid JSON");
    return [];
  }
  if (!Array.isArray(v)) return [];
  return v.flatMap((e) => {
    if (typeof e !== "object" || e === null) return [];
    const { name, url } = e as Record<string, unknown>;
    if (typeof name !== "string" || typeof url !== "string") return [];
    try {
      const u = new URL(url);
      if (u.protocol !== "ws:" && u.protocol !== "wss:") return [];
    } catch {
      return [];
    }
    return [{ name: name.slice(0, 64), url }];
  });
}

export function GET(): Response {
  const env = (globalThis as { process?: { env: Record<string, string | undefined> } }).process?.env ?? {};
  return Response.json(parseServers(env.DATSTRIKE_SERVERS), { headers: { "Cache-Control": "public, max-age=60" } });
}
