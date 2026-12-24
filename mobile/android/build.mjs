// Builds Pebble.apk without the Android SDK, only from openly licensed parts
// on Maven: node android/build.mjs
//
// Needs Node and a JDK (17 or newer). The first run downloads about 215 MB.

import { createHash } from 'node:crypto';
import { cp, mkdir, readdir, rename, rm, stat, writeFile } from 'node:fs/promises';
import { execFileSync, spawnSync } from 'node:child_process';
import { homedir } from 'node:os';
import { delimiter, join, relative, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const VERSION = '0.6.0';
const VERSION_CODE = 6;
const MIN_SDK = 26;
const TARGET_SDK = 35;

const here = fileURLToPath(new URL('.', import.meta.url));
const libs = join(here, '.libs');
const out = join(here, 'build');
const GOOGLE = 'https://dl.google.com/android/maven2/com/android/tools';
const AAPT = { win32: ['windows', '0cca28660dd8f8ac75c28023c14e929392e6d094ddac1564945d6ceca8fc6df8'] }[process.platform];
if (!AAPT) throw new Error('Only set up for Windows. Add the aapt2 jar of your system to AAPT.');
const LIBRARIES = {
  // Android 15 itself, to compile against.
  'android-all.jar': ['https://repo1.maven.org/maven2/org/robolectric/android-all/15-robolectric-14663667-2/android-all-15-robolectric-14663667-2.jar', '34ffc4b2ab328bb255d5e4752a20d50f815a739dbe4340b6819057b2f56cc132'],
  'r8.jar': [`${GOOGLE}/r8/9.6.3/r8-9.6.3.jar`, '1b6a1ae2e088c7821256c71e1e5df7b0d0b1e4ed397bede779bfe116754895ac'],
  'apksig.jar': [`${GOOGLE}/build/apksig/9.5.3/apksig-9.5.3.jar`, '7ae2e5980c77d853e3513074ee7c822bbdcdcde1668889d17faa7fe8bc8aa821'],
  'aapt2.jar': [`${GOOGLE}/build/aapt2/9.5.3-16666295/aapt2-9.5.3-16666295-${AAPT[0]}.jar`, AAPT[1]],
};

const run = (program, ...args) => execFileSync(program, args, { stdio: ['ignore', 'inherit', 'inherit'], cwd: out });
const exists = (path) => stat(path).then(() => true, () => false);

/** The Android library comes without java.lang and friends, which D8 wants to see. */
const javaHome = /java\.home = (.+)/.exec(spawnSync('java', ['-XshowSettings:properties', '-version'], { encoding: 'utf8' }).stderr)[1].trim();

async function library(name) {
  const [url, hash] = LIBRARIES[name];
  const file = join(libs, name);
  if (await exists(file)) return file;
  console.log(`Downloading ${name}`);
  const response = await fetch(url);
  if (!response.ok) throw new Error(`${url}: ${response.status}`);
  const bytes = Buffer.from(await response.arrayBuffer());
  const found = createHash('sha256').update(bytes).digest('hex');
  if (found !== hash) throw new Error(`${name} is not the expected file: ${found}`);
  await writeFile(`${file}.part`, bytes);
  await rename(`${file}.part`, file);
  return file;
}

await mkdir(libs, { recursive: true });
const [android, r8, apksig, aapt] = await Promise.all(['android-all.jar', 'r8.jar', 'apksig.jar', 'aapt2.jar'].map(library));
await rm(out, { recursive: true, force: true });
await mkdir(join(out, 'classes'), { recursive: true });

// The page. The service worker is only for browsers.
const assets = join(out, 'assets');
await cp(join(here, '../web'), join(assets, 'web'), { recursive: true, filter: (file) => !/sw\.js$|\.webmanifest$|\.png$/.test(file) });

run('jar', '--extract', '--file', aapt);
const aapt2 = join(out, 'aapt2.exe');
run(aapt2, 'compile', '--dir', join(here, 'res'), '-o', 'res.zip');
run(aapt2, 'link', 'res.zip', '-I', android, '--manifest', join(here, 'AndroidManifest.xml'), '--java', 'gen', '-o', 'app.apk',
  '--min-sdk-version', `${MIN_SDK}`, '--target-sdk-version', `${TARGET_SDK}`, '--version-code', `${VERSION_CODE}`, '--version-name', VERSION);

const sources = ['src/app/pebble/phone', 'build/gen/app/pebble/phone'].map((folder) => join(here, folder));
const files = (await Promise.all(sources.map(async (folder) => (await readdir(folder)).map((name) => join(folder, name))))).flat();
run('javac', '--release', '11', '-Xlint:all,-options,-classfile,-serial', '-encoding', 'UTF-8', '-cp', android, '-d', 'classes', ...files);
run('jar', '--create', '--no-manifest', '--file', 'classes.jar', '-C', 'classes', '.');
run('java', '-cp', r8, 'com.android.tools.r8.D8', '--release', '--min-api', `${MIN_SDK}`, '--lib', android, '--lib', javaHome, '--output', out, 'classes.jar');
// Not packed by aapt2: on Windows it names files with backslashes, which Android cannot find.
// Files only: a packed folder would open as an empty file.
const packed = (await readdir(assets, { recursive: true, withFileTypes: true }))
  .filter((entry) => entry.isFile())
  .map((entry) => relative(out, join(entry.parentPath, entry.name)));
run('jar', '--update', '--no-manifest', '--file', 'app.apk', 'classes.dex', ...packed);

// A key of your own for apps that others get, else the usual debug key of this
// computer. An update only installs over an app with the same key.
const ownKey = process.env.PEBBLE_KEYSTORE;
if (ownKey && !process.env.PEBBLE_KEYSTORE_PASSWORD) throw new Error('PEBBLE_KEYSTORE needs PEBBLE_KEYSTORE_PASSWORD.');
const keystore = ownKey ? resolve(ownKey) : join(homedir(), '.android', 'debug.keystore');
if (!ownKey && !(await exists(keystore))) {
  await mkdir(join(homedir(), '.android'), { recursive: true });
  run('keytool', '-genkeypair', '-keystore', keystore, '-storepass', 'android', '-keypass', 'android', '-alias', 'androiddebugkey',
    '-keyalg', 'RSA', '-keysize', '2048', '-validity', '10000', '-dname', 'CN=Android Debug,O=Android,C=US');
}
const apk = join(here, 'Pebble.apk');
await rm(apk, { force: true });
run('java', '-cp', [apksig, here].join(delimiter), join(here, 'Sign.java'), 'app.apk', apk, keystore);
console.log(`Built ${apk} (${Math.round((await stat(apk)).size / 1024)} KB)`);
if (!ownKey) console.log('Signed with a debug key: fine for your own phone, not for giving it to others.');
