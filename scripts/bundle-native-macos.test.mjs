import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { access, chmod, mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { delimiter, join } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

const root = fileURLToPath(new URL("../", import.meta.url));

test("main and preview bundles have separate identities and data; distribution is explicit", {
  skip: process.platform === "win32",
}, async (t) => {
  const directory = await mkdtemp(join(tmpdir(), "monocode-bundle-data-"));
  t.after(() => rm(directory, { recursive: true, force: true }));
  const bin = join(directory, "bin");
  const target = join(directory, "target with spaces");
  await mkdir(bin);
  // Exercise packaging without signing or opening an app.
  for (const [name, script] of [
    ["uname", "#!/bin/sh\nprintf 'Darwin\\n'\n"],
    ["codesign", "#!/bin/sh\nexit 0\n"],
  ]) {
    await writeFile(join(bin, name), script);
    await chmod(join(bin, name), 0o755);
  }
  for (const [profile, override, role, mode, name, id, data] of [
    ["native-dev", undefined, undefined, "dev-data", "Monocode Preview", "dev.usemono.gpui.preview", "Monocode Preview"],
    ["release", undefined, undefined, "dev-data", "Monocode Preview", "dev.usemono.gpui.preview", "Monocode Preview"],
    ["native-dev", "dev-data", "main", "dev-data", "Monocode", "dev.usemono.gpui", "Monocode Development"],
    ["release", "monocode-data", "distribution", "monocode-data", "Monocode Native", "dev.usemono.gpui", "Monocode Development"],
    ["native-dev", "monocode-data", undefined, "monocode-data", "Monocode Preview", "dev.usemono.gpui.preview", "Monocode Preview"],
  ]) {
    await t.test(`${profile}: ${role ?? "preview"}, ${override ?? "default"}`, async () => {
      const output = join(target, profile);
      await mkdir(output, { recursive: true });
      const executable = join(output, "monocode-gpui");
      await writeFile(executable, "#!/bin/sh\nprintf '%s\\n' \"$@\"\n");
      await chmod(executable, 0o755);
      const args = ["scripts/bundle-native-macos.sh", profile, target, "0.16.0"];
      if (override) args.push(override);
      if (role) args.push(role);
      const packaged = spawnSync("bash", args, {
        cwd: root,
        env: { ...process.env, MONOCODE_PREVIEW_COPY_SETUP: "0", PATH: `${bin}${delimiter}${process.env.PATH}` },
        encoding: "utf8",
      });
      assert.ifError(packaged.error);
      assert.equal(packaged.status, 0, packaged.stdout + packaged.stderr);
      const bundle = join(output, `${name}.app/Contents`);
      const plist = await readFile(join(bundle, "Info.plist"), "utf8");
      assert.ok(plist.includes(`<key>MonocodeDataMode</key><string>${mode}</string>`));
      assert.ok(plist.includes(`<key>CFBundleIdentifier</key><string>${id}</string>`));
      assert.ok(plist.includes(`<key>CFBundleDisplayName</key><string>${name}</string>`));
      assert.ok(plist.includes(`<key>MonocodeDevelopmentDirectory</key><string>${data}</string>`));
      // macOS rejects menu bar items from a process that exec'd after launch.
      assert.ok(plist.includes("<key>CFBundleExecutable</key><string>monocode-gpui</string>"));
      await assert.rejects(access(join(bundle, "MacOS/monocode-launcher")));
      const launched = spawnSync(join(bundle, "MacOS/monocode-gpui"), ["--cwd", "a project with spaces"], {
        encoding: "utf8",
      });
      assert.ifError(launched.error);
      assert.equal(launched.status, 0, launched.stderr);
      assert.deepEqual(launched.stdout.trim().split("\n"), ["--cwd", "a project with spaces"]);
    });
  }
});
