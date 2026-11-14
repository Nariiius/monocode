const { withPodfile, withXcodeProject } = require("expo/config-plugins");

// expo-updates 57 runs a quoted script path as a new shell command string,
// where spaces become word separators. Invoke the script directly instead.
module.exports = function withSpacesSafeUpdates(config) {
  config = withXcodeProject(config, (config) => {
    const phases = config.modResults.hash.project.objects.PBXShellScriptBuildPhase ?? {};
    for (const phase of Object.values(phases)) {
      if (typeof phase !== "object" || !phase.shellScript) continue;
      const raw = phase.shellScript;
      const script = raw.startsWith('"')
        ? JSON.parse(raw.replace(/\n/g, "\\n").replace(/\r/g, "\\r").replace(/\t/g, "\\t"))
        : raw;
      const quoted = script.split("\n").map((line) =>
        line.startsWith("`") && line.endsWith("`") && line.includes("react-native-xcode.sh")
          ? '"$(' + line.slice(1, -1) + ')"'
          : line,
      ).join("\n");
      phase.shellScript = JSON.stringify(quoted);
    }
    return config;
  });
  return withPodfile(config, (config) => {
    const marker = "# Monocode: preserve spaces in the Expo updates script path";
    if (config.modResults.contents.includes(marker)) return config;
    const anchor = "post_install do |installer|";
    if (!config.modResults.contents.includes(anchor))
      throw new Error("Could not find CocoaPods post_install for the updates path fix");
    config.modResults.contents = config.modResults.contents.replace(anchor, `${anchor}
    ${marker}
    installer.pods_project.targets.each do |target|
      next unless target.name == 'EXUpdates'
      target.shell_script_build_phases.each do |phase|
        next unless phase.name.to_s.include?('Generate updates resources')
        phase.shell_script = phase.shell_script.sub('bash -l -c ', 'bash ')
      end
    end
`);
    return config;
  });
};
