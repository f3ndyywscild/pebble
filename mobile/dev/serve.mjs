// Serves the phone app on this computer, for trying it in a browser:
//   node dev/serve.mjs          with the real Spotify, on http://127.0.0.1:8990
//   node dev/serve.mjs --demo   with a made-up one, on http://127.0.0.1:8991

import { createReadStream } from 'node:fs';
import { stat } from 'node:fs/promises';
import { createServer } from 'node:http';
import { extname, join, normalize, sep } from 'node:path';
import { fileURLToPath } from 'node:url';
import { fakeSpotify } from './fake-spotify.mjs';

const web = fileURLToPath(new URL('../web', import.meta.url));
const demo = process.argv.includes('--demo');
const port = Number(process.env.PORT) || (demo ? 8991 : 8990);
const fake = demo ? fakeSpotify() : null;
const TYPES = {
  '.html': 'text/html', '.js': 'text/javascript', '.css': 'text/css', '.svg': 'image/svg+xml', '.png': 'image/png',
  '.webmanifest': 'application/manifest+json',
};

const server = createServer(async (request, response) => {
  const url = new URL(request.url, `http://127.0.0.1:${port}`);
  if (fake && (await fake(request, response, url))) return;
  // Spotify sends the browser back to /login, the address Pebble registers.
  const path = url.pathname === '/' || url.pathname === '/login' ? '/index.html' : decodeURIComponent(url.pathname);
  const file = normalize(join(web, path));
  const found = file.startsWith(web + sep) && (await stat(file).catch(() => null))?.isFile();
  if (!found) return response.writeHead(404).end('Nothing here.');
  response.writeHead(200, { 'Content-Type': `${TYPES[extname(file)] ?? 'application/octet-stream'}; charset=utf-8`, 'Cache-Control': 'no-store' });
  createReadStream(file).pipe(response);
});
// Only this computer can reach it.
server.listen(port, '127.0.0.1', () => console.log(`Pebble is on http://127.0.0.1:${port}${demo ? ' (demo)' : ''}`));
