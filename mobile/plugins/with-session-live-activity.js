const fs = require("node:fs");
const path = require("node:path");
const { withInfoPlist, withXcodeProject } = require("expo/config-plugins");

const targetName = "SessionLiveActivity";

module.exports = function withSessionLiveActivity(config) {
  const bundleIdentifier = `${config.ios.bundleIdentifier}.activity`;
  const eas = (config.extra ??= {}).eas ??= {};
  const build = (eas.build ??= {}).experimental ??= {};
  const ios = (build.ios ??= {});
  ios.appExtensions ??= [];
  if (!ios.appExtensions.some((extension) => extension.targetName === targetName)) {
    ios.appExtensions.push({ targetName, bundleIdentifier });
  }

  config = withInfoPlist(config, (config) => {
    config.modResults.NSSupportsLiveActivities = true;
    return config;
  });

  return withXcodeProject(config, (config) => {
    const { modRequest, modResults: project } = config;
    const folder = path.join(modRequest.platformProjectRoot, targetName);
    fs.mkdirSync(folder, { recursive: true });
    for (const name of ["Info.plist", "SessionLiveActivityWidget.swift"]) {
      fs.copyFileSync(path.join(modRequest.projectRoot, "live-activity", name), path.join(folder, name));
    }
    const attributes = "SessionActivityAttributes.swift";
    fs.copyFileSync(
      path.join(modRequest.projectRoot, "modules", "monocode-link", "ios", attributes),
      path.join(folder, attributes),
    );

    let extension = Object.values(project.pbxNativeTargetSection())
      .find((target) => target.name?.replace(/^"|"$/g, "") === targetName);
    if (!extension) {
      const target = project.addTarget(targetName, "app_extension", targetName, bundleIdentifier);
      extension = target.pbxNativeTarget;
      const sources = [attributes, "SessionLiveActivityWidget.swift"].map((name) => `${targetName}/${name}`);
      project.addBuildPhase(sources, "PBXSourcesBuildPhase", "Sources", target.uuid);
      const group = project.addPbxGroup(sources, targetName, '"."');
      project.addToPbxGroup(group.uuid, project.getFirstProject().firstProject.mainGroup);
    }

    const objects = project.hash.project.objects;
    const configurations = (nativeTarget) =>
      objects.XCConfigurationList[nativeTarget.buildConfigurationList].buildConfigurations
        .map(({ value }) => objects.XCBuildConfiguration[value]);
    const appConfigurations = configurations(project.getFirstTarget().firstTarget);
    for (const configuration of configurations(extension)) {
      const settings = appConfigurations.find((app) => app.name === configuration.name)?.buildSettings ?? {};
      Object.assign(configuration.buildSettings, {
        APPLICATION_EXTENSION_API_ONLY: "YES",
        CODE_SIGN_STYLE: "Automatic",
        CURRENT_PROJECT_VERSION: config.ios.infoPlist?.CFBundleVersion
          ?? config.ios.buildNumber ?? settings.CURRENT_PROJECT_VERSION ?? "1",
        INFOPLIST_FILE: `${targetName}/Info.plist`,
        IPHONEOS_DEPLOYMENT_TARGET: settings.IPHONEOS_DEPLOYMENT_TARGET ?? "16.4",
        MARKETING_VERSION: config.ios.infoPlist?.CFBundleShortVersionString
          ?? config.version ?? settings.MARKETING_VERSION ?? "1.0.0",
        PRODUCT_BUNDLE_IDENTIFIER: bundleIdentifier,
        SWIFT_VERSION: "5.0",
        TARGETED_DEVICE_FAMILY: settings.TARGETED_DEVICE_FAMILY ?? '"1,2"',
      });
      if (settings.DEVELOPMENT_TEAM) {
        configuration.buildSettings.DEVELOPMENT_TEAM = settings.DEVELOPMENT_TEAM;
      }
    }
    return config;
  });
};
