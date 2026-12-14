import versionMeta from "../../../version.json";

export interface AppVersionInfo {
  appVersion: string;
  schemaVersion: number;
  pricingCatalogVersion: string;
  classifierVersion: string;
  releaseChannel: string;
  repository: string;
}

export const VERSION_INFO: AppVersionInfo = versionMeta;
