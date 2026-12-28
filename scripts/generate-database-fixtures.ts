import { Database } from "bun:sqlite";
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { access, mkdir, readFile, readdir, rm, writeFile } from "node:fs/promises";
import { join } from "node:path";

type ReleaseStatus = "official" | "candidate";

type UsageFact = {
  day: string;
  observedTokens: number;
  pricedTokens: number;
  costUsd: number;
  complete: boolean;
  pricingBasis: string;
  pricingFingerprint: string;
};

type FixtureDefinition = {
  tag: string;
  sourceCommit: string;
  releaseStatus: ReleaseStatus;
  revision: string;
  lifecycleVersion: 4 | 5 | 6 | 7;
  updateStateVersion: 1 | 2 | 3;
  codexUsageIndexVersion: 2 | 6 | 7 | 8 | 9 | 10 | 11 | 12 | 13;
  hasClaudeUsageIndex: boolean;
  hasTopModelUsage: boolean;
  hasExplicitVersions: boolean;
};

type FixtureManifestEntry = {
  tag: string;
  database: string;
  sha256: string;
  sourceCommit: string;
  releaseStatus: ReleaseStatus;
  sourceSchema: {
    databaseFormat: number;
    lifecycle: number;
    sanitizedDesktopState: 4 | 5 | 6 | 7;
    codexUsageIndex: 2 | 3 | 6 | 7 | 8 | 9 | 10 | 11 | 12 | 13;
    claudeUsageIndex: 3 | 4 | 7 | 8 | 9 | null;
    updateState: 1 | 2 | 3;
    databaseCoordinator: 1 | null;
  };
  sourceFeatures: {
    providerSettings: boolean;
    automaticUpdateChecks: boolean;
    claudeUsageIndex: boolean;
    retainedUsage: boolean;
    topModelUsage: boolean;
  };
  expectedState: {
    revision: string;
    profile: {
      status: "ready";
      displayName: string;
      touchGrassId: string;
    };
    providerSettingsAfterUpgrade: {
      codex: boolean;
      claude: boolean;
    };
    usage: {
      codex: UsageFact[];
      claude: UsageFact[];
    };
    automaticChecksEnabledAfterUpgrade: boolean;
    lastAutomaticCheckAt: number;
    offeredVersion: string;
    minimumRequiredVersion: string;
  };
};

type FixtureManifest = {
  formatVersion: number;
  generatedBy?: string;
  fixtures: FixtureManifestEntry[];
};

const fixturesRoot = join(
  import.meta.dir,
  "..",
  "apps",
  "desktop",
  "src-tauri",
  "tests",
  "fixtures",
  "releases",
);
const manifestPath = join(fixturesRoot, "manifest.json");
const databaseName = "touchgrassbar.sqlite3";
const profileDisplayName = "Fixture Tokenmaxxer";
const generatedAt = "2026-01-02T03:04:05Z";
const claudeRootDigest = createHash("sha256").update("/fixture/claude").digest("hex");

const definitions: FixtureDefinition[] = [
  {
    tag: "v0.0.3",
    sourceCommit: "1cb6d7a8eb308d297753f1a97cf1be449a6de9ac",
    releaseStatus: "official",
    revision: "303",
    lifecycleVersion: 4,
    updateStateVersion: 1,
    codexUsageIndexVersion: 2,
    hasClaudeUsageIndex: false,
    hasTopModelUsage: false,
    hasExplicitVersions: false,
  },
  {
    tag: "v0.0.4",
    sourceCommit: "eb809d7ba737c37f0c007c318a653c098b3512c6",
    releaseStatus: "official",
    revision: "304",
    lifecycleVersion: 4,
    updateStateVersion: 1,
    codexUsageIndexVersion: 2,
    hasClaudeUsageIndex: false,
    hasTopModelUsage: false,
    hasExplicitVersions: false,
  },
  {
    tag: "v0.0.5",
    sourceCommit: "7cae76253f7f5b9f318f8dcc04c90482d3816db0",
    releaseStatus: "official",
    revision: "305",
    lifecycleVersion: 4,
    updateStateVersion: 1,
    codexUsageIndexVersion: 2,
    hasClaudeUsageIndex: false,
    hasTopModelUsage: false,
    hasExplicitVersions: false,
  },
  {
    tag: "v0.0.6",
    sourceCommit: "2c6145ec9381eb188ca4d4921a2f9a2d66db626b",
    releaseStatus: "official",
    revision: "306",
    lifecycleVersion: 4,
    updateStateVersion: 2,
    codexUsageIndexVersion: 2,
    hasClaudeUsageIndex: false,
    hasTopModelUsage: false,
    hasExplicitVersions: false,
  },
  {
    tag: "v0.0.7",
    sourceCommit: "815dece502f2d762c7327d4a2e19fb007bcd665e",
    releaseStatus: "official",
    revision: "307",
    lifecycleVersion: 5,
    updateStateVersion: 2,
    codexUsageIndexVersion: 2,
    hasClaudeUsageIndex: true,
    hasTopModelUsage: true,
    hasExplicitVersions: false,
  },
  {
    tag: "v0.0.8",
    sourceCommit: "78833ce632150750c40f483d2ffde015de35a65e",
    releaseStatus: "official",
    revision: "308",
    lifecycleVersion: 5,
    updateStateVersion: 2,
    codexUsageIndexVersion: 2,
    hasClaudeUsageIndex: true,
    hasTopModelUsage: true,
    hasExplicitVersions: false,
  },
  {
    tag: "v0.0.9",
    sourceCommit: "d01e60e067dc1202f45908851fc271ac78b5e5df",
    releaseStatus: "official",
    revision: "309",
    lifecycleVersion: 5,
    updateStateVersion: 3,
    codexUsageIndexVersion: 6,
    hasClaudeUsageIndex: true,
    hasTopModelUsage: true,
    hasExplicitVersions: true,
  },
  {
    tag: "v0.0.10",
    sourceCommit: "6b8a7e0d0ad24d67918a0cd711062197253c927a",
    releaseStatus: "official",
    revision: "310",
    lifecycleVersion: 5,
    updateStateVersion: 3,
    codexUsageIndexVersion: 8,
    hasClaudeUsageIndex: true,
    hasTopModelUsage: true,
    hasExplicitVersions: true,
  },
  {
    tag: "v0.0.11",
    sourceCommit: "fd573fc6f1f1c793fb57eb4ef3e45144c06f1d9f",
    releaseStatus: "official",
    revision: "311",
    lifecycleVersion: 5,
    updateStateVersion: 3,
    codexUsageIndexVersion: 8,
    hasClaudeUsageIndex: true,
    hasTopModelUsage: true,
    hasExplicitVersions: true,
  },
  {
    tag: "v0.0.12",
    sourceCommit: "696c12c8be762f3714e7d91b900f19544d2fcd09",
    releaseStatus: "official",
    revision: "312",
    lifecycleVersion: 5,
    updateStateVersion: 3,
    codexUsageIndexVersion: 8,
    hasClaudeUsageIndex: true,
    hasTopModelUsage: true,
    hasExplicitVersions: true,
  },
  {
    tag: "v0.0.13",
    sourceCommit: "a6969ec8e90b83779ed1d642fa423f7dcfa96114",
    releaseStatus: "official",
    revision: "313",
    lifecycleVersion: 5,
    updateStateVersion: 3,
    codexUsageIndexVersion: 9,
    hasClaudeUsageIndex: true,
    hasTopModelUsage: true,
    hasExplicitVersions: true,
  },
  {
    tag: "v0.0.14",
    sourceCommit: "50f49922faa713c71f108c4ae965e681ceb8a067",
    releaseStatus: "official",
    revision: "314",
    lifecycleVersion: 5,
    updateStateVersion: 3,
    codexUsageIndexVersion: 9,
    hasClaudeUsageIndex: true,
    hasTopModelUsage: true,
    hasExplicitVersions: true,
  },
  {
    tag: "v0.0.15",
    sourceCommit: "0331adc1017b5d86b361fe9552e5ff018393224c",
    releaseStatus: "official",
    revision: "315",
    lifecycleVersion: 5,
    updateStateVersion: 3,
    codexUsageIndexVersion: 9,
    hasClaudeUsageIndex: true,
    hasTopModelUsage: true,
    hasExplicitVersions: true,
  },
  {
    tag: "v0.0.16",
    sourceCommit: "daeb7a3373615621ffb0a35da3657a372d010c59",
    releaseStatus: "official",
    revision: "316",
    lifecycleVersion: 5,
    updateStateVersion: 3,
    codexUsageIndexVersion: 9,
    hasClaudeUsageIndex: true,
    hasTopModelUsage: true,
    hasExplicitVersions: true,
  },
  {
    tag: "v0.0.17",
    sourceCommit: "be9d160a55071326e54b4c181ce2a8662f91ad0c",
    releaseStatus: "official",
    revision: "317",
    lifecycleVersion: 5,
    updateStateVersion: 3,
    codexUsageIndexVersion: 9,
    hasClaudeUsageIndex: true,
    hasTopModelUsage: true,
    hasExplicitVersions: true,
  },
  {
    tag: "v0.0.18",
    sourceCommit: "7a3edc3c161376f5e014150972a851cd249fd657",
    releaseStatus: "official",
    revision: "318",
    lifecycleVersion: 5,
    updateStateVersion: 3,
    codexUsageIndexVersion: 9,
    hasClaudeUsageIndex: true,
    hasTopModelUsage: true,
    hasExplicitVersions: true,
  },
  {
    tag: "v0.0.19",
    sourceCommit: "3d7996fa6f2bf56efaea9bcde2c72fa81114d3c3",
    releaseStatus: "official",
    revision: "319",
    lifecycleVersion: 5,
    updateStateVersion: 3,
    codexUsageIndexVersion: 9,
    hasClaudeUsageIndex: true,
    hasTopModelUsage: true,
    hasExplicitVersions: true,
  },
  {
    tag: "v0.0.20",
    sourceCommit: "516a943bb1b556248c5ce0728d8a9ca7e6ad95b1",
    releaseStatus: "official",
    revision: "320",
    lifecycleVersion: 5,
    updateStateVersion: 3,
    codexUsageIndexVersion: 9,
    hasClaudeUsageIndex: true,
    hasTopModelUsage: true,
    hasExplicitVersions: true,
  },
  {
    tag: "v0.0.21",
    sourceCommit: "b70bc85156b18f29a953ae0c53b17cbbd994290e",
    releaseStatus: "official",
    revision: "321",
    lifecycleVersion: 5,
    updateStateVersion: 3,
    codexUsageIndexVersion: 9,
    hasClaudeUsageIndex: true,
    hasTopModelUsage: true,
    hasExplicitVersions: true,
  },
  {
    tag: "v0.0.22",
    sourceCommit: "4d2a741a3981e4a1a93238aa30c9761d6dfd542b",
    releaseStatus: "official",
    revision: "322",
    lifecycleVersion: 5,
    updateStateVersion: 3,
    codexUsageIndexVersion: 9,
    hasClaudeUsageIndex: true,
    hasTopModelUsage: true,
    hasExplicitVersions: true,
  },
  {
    tag: "v0.0.23",
    sourceCommit: "0deb33082c5014f1a7d7bb9df12d73583613aaf6",
    releaseStatus: "official",
    revision: "323",
    lifecycleVersion: 5,
    updateStateVersion: 3,
    codexUsageIndexVersion: 9,
    hasClaudeUsageIndex: true,
    hasTopModelUsage: true,
    hasExplicitVersions: true,
  },
  {
    tag: "v0.0.24",
    sourceCommit: "a36697e93e72285ba13bb03304c19d1b62c58f2a",
    releaseStatus: "official",
    revision: "324",
    lifecycleVersion: 5,
    updateStateVersion: 3,
    codexUsageIndexVersion: 9,
    hasClaudeUsageIndex: true,
    hasTopModelUsage: true,
    hasExplicitVersions: true,
  },
  {
    tag: "v0.0.25",
    sourceCommit: "8fd8a7057d9dee3005077f6a30422c183e8d2c99",
    releaseStatus: "official",
    revision: "325",
    lifecycleVersion: 5,
    updateStateVersion: 3,
    codexUsageIndexVersion: 9,
    hasClaudeUsageIndex: true,
    hasTopModelUsage: true,
    hasExplicitVersions: true,
  },
  {
    tag: "v0.0.26",
    sourceCommit: "c2503fbbbf49388eba06f4c41991b7167e03832d",
    releaseStatus: "official",
    revision: "326",
    lifecycleVersion: 5,
    updateStateVersion: 3,
    codexUsageIndexVersion: 9,
    hasClaudeUsageIndex: true,
    hasTopModelUsage: true,
    hasExplicitVersions: true,
  },
  {
    tag: "v0.0.27",
    sourceCommit: "1e5f88123ea8cc0c9ab1d50539a4b938a9c9de9f",
    releaseStatus: "official",
    revision: "327",
    lifecycleVersion: 5,
    updateStateVersion: 3,
    codexUsageIndexVersion: 9,
    hasClaudeUsageIndex: true,
    hasTopModelUsage: true,
    hasExplicitVersions: true,
  },
  {
    tag: "v0.0.28",
    sourceCommit: "3b26ce512554af955cc627f2f2dd5b2b5843f2df",
    releaseStatus: "official",
    revision: "328",
    lifecycleVersion: 5,
    updateStateVersion: 3,
    codexUsageIndexVersion: 9,
    hasClaudeUsageIndex: true,
    hasTopModelUsage: true,
    hasExplicitVersions: true,
  },
  {
    tag: "v0.0.29",
    sourceCommit: "39b108262814a7326f4aee93a0e93e969f3abe1b",
    releaseStatus: "official",
    revision: "329",
    lifecycleVersion: 5,
    updateStateVersion: 3,
    codexUsageIndexVersion: 9,
    hasClaudeUsageIndex: true,
    hasTopModelUsage: true,
    hasExplicitVersions: true,
  },
  {
    tag: "v0.0.30",
    sourceCommit: "772823fc5999c31f73953d6f3a4a1189ee315da7",
    releaseStatus: "official",
    revision: "330",
    lifecycleVersion: 5,
    updateStateVersion: 3,
    codexUsageIndexVersion: 9,
    hasClaudeUsageIndex: true,
    hasTopModelUsage: true,
    hasExplicitVersions: true,
  },
  {
    tag: "v0.0.31",
    sourceCommit: "422ae98b66815b7e8cf029f021eea6f522b10ca5",
    releaseStatus: "official",
    revision: "331",
    lifecycleVersion: 5,
    updateStateVersion: 3,
    codexUsageIndexVersion: 9,
    hasClaudeUsageIndex: true,
    hasTopModelUsage: true,
    hasExplicitVersions: true,
  },
  {
    tag: "v0.0.32",
    sourceCommit: "6f660db64a821fc6557e97266d1a8663610cbcb5",
    releaseStatus: "official",
    revision: "332",
    lifecycleVersion: 5,
    updateStateVersion: 3,
    codexUsageIndexVersion: 9,
    hasClaudeUsageIndex: true,
    hasTopModelUsage: true,
    hasExplicitVersions: true,
  },
  {
    tag: "v0.0.33",
    sourceCommit: "0c4253b4b6195ec1cf3df101209a50857b176efc",
    releaseStatus: "official",
    revision: "333",
    lifecycleVersion: 5,
    updateStateVersion: 3,
    codexUsageIndexVersion: 9,
    hasClaudeUsageIndex: true,
    hasTopModelUsage: true,
    hasExplicitVersions: true,
  },
  {
    tag: "v0.0.34",
    sourceCommit: "9eeaef07fdaa98b138f3025359f21a4321247e1e",
    releaseStatus: "official",
    revision: "334",
    lifecycleVersion: 5,
    updateStateVersion: 3,
    codexUsageIndexVersion: 9,
    hasClaudeUsageIndex: true,
    hasTopModelUsage: true,
    hasExplicitVersions: true,
  },
  {
    tag: "v0.0.35",
    sourceCommit: "8ad2fdb7f6eba4bbee8b97fcc8a74aaf1b9c7e5d",
    releaseStatus: "official",
    revision: "335",
    lifecycleVersion: 5,
    updateStateVersion: 3,
    codexUsageIndexVersion: 9,
    hasClaudeUsageIndex: true,
    hasTopModelUsage: true,
    hasExplicitVersions: true,
  },
  {
    tag: "v0.0.36",
    sourceCommit: "1d1336f9e13a3d1b15f7a8eefb0cf911edf4b925",
    releaseStatus: "official",
    revision: "336",
    lifecycleVersion: 5,
    updateStateVersion: 3,
    codexUsageIndexVersion: 9,
    hasClaudeUsageIndex: true,
    hasTopModelUsage: true,
    hasExplicitVersions: true,
  },
  {
    tag: "v0.0.37",
    sourceCommit: "65cd0529cbd23e8f1e2d000752f36be91ff0d372",
    releaseStatus: "official",
    revision: "337",
    lifecycleVersion: 5,
    updateStateVersion: 3,
    codexUsageIndexVersion: 9,
    hasClaudeUsageIndex: true,
    hasTopModelUsage: true,
    hasExplicitVersions: true,
  },
  {
    tag: "v0.0.38",
    sourceCommit: "89ed94b089316e0da66501edf82325be580402ca",
    releaseStatus: "official",
    revision: "338",
    lifecycleVersion: 5,
    updateStateVersion: 3,
    codexUsageIndexVersion: 10,
    hasClaudeUsageIndex: true,
    hasTopModelUsage: true,
    hasExplicitVersions: true,
  },
  {
    tag: "v0.0.39",
    sourceCommit: "9b8de5669646c356c8d4b36802e27b5e897ab31f",
    releaseStatus: "official",
    revision: "339",
    lifecycleVersion: 5,
    updateStateVersion: 3,
    codexUsageIndexVersion: 10,
    hasClaudeUsageIndex: true,
    hasTopModelUsage: true,
    hasExplicitVersions: true,
  },
  {
    tag: "v0.0.40",
    sourceCommit: "c0b236f435dade6b619087f1fb9516d792d67284",
    releaseStatus: "official",
    revision: "340",
    lifecycleVersion: 5,
    updateStateVersion: 3,
    codexUsageIndexVersion: 10,
    hasClaudeUsageIndex: true,
    hasTopModelUsage: true,
    hasExplicitVersions: true,
  },
  {
    tag: "v0.0.41",
    sourceCommit: "24b6d45e413ac65477982c0fbf700bed653ab269",
    releaseStatus: "official",
    revision: "341",
    lifecycleVersion: 5,
    updateStateVersion: 3,
    codexUsageIndexVersion: 10,
    hasClaudeUsageIndex: true,
    hasTopModelUsage: true,
    hasExplicitVersions: true,
  },
  {
    tag: "v0.0.42",
    sourceCommit: "0e406e46cb1a196170fe784121aaa3b963eccf49",
    releaseStatus: "official",
    revision: "342",
    lifecycleVersion: 5,
    updateStateVersion: 3,
    codexUsageIndexVersion: 10,
    hasClaudeUsageIndex: true,
    hasTopModelUsage: true,
    hasExplicitVersions: true,
  },
  {
    tag: "v0.0.43",
    sourceCommit: "9706f6750e2cf467646665b86c96216eb1cb6157",
    releaseStatus: "official",
    revision: "343",
    lifecycleVersion: 5,
    updateStateVersion: 3,
    codexUsageIndexVersion: 10,
    hasClaudeUsageIndex: true,
    hasTopModelUsage: true,
    hasExplicitVersions: true,
  },
  {
    tag: "v0.0.44",
    sourceCommit: "56e86807ad047e1633db8aab40ceb3f42c9b7d06",
    releaseStatus: "official",
    revision: "344",
    lifecycleVersion: 5,
    updateStateVersion: 3,
    codexUsageIndexVersion: 10,
    hasClaudeUsageIndex: true,
    hasTopModelUsage: true,
    hasExplicitVersions: true,
  },
  {
    tag: "v0.0.45",
    sourceCommit: "9c934bcdb1c4d1f1e167547677107514b24dc288",
    releaseStatus: "official",
    revision: "345",
    lifecycleVersion: 5,
    updateStateVersion: 3,
    codexUsageIndexVersion: 10,
    hasClaudeUsageIndex: true,
    hasTopModelUsage: true,
    hasExplicitVersions: true,
  },
  {
    tag: "v0.0.46",
    sourceCommit: "3a2885e20fb8bc3dd27fadc24188a00d925163e4",
    releaseStatus: "official",
    revision: "346",
    lifecycleVersion: 5,
    updateStateVersion: 3,
    codexUsageIndexVersion: 10,
    hasClaudeUsageIndex: true,
    hasTopModelUsage: true,
    hasExplicitVersions: true,
  },
  {
    tag: "v0.0.47",
    sourceCommit: "99eb1c96b57432241501f7eed96b7c6363ac3580",
    releaseStatus: "official",
    revision: "347",
    lifecycleVersion: 5,
    updateStateVersion: 3,
    codexUsageIndexVersion: 10,
    hasClaudeUsageIndex: true,
    hasTopModelUsage: true,
    hasExplicitVersions: true,
  },
  {
    tag: "v0.0.48",
    sourceCommit: "1f37e78316d27c0ab89497c1821b6406fbb6a5fd",
    releaseStatus: "official",
    revision: "348",
    lifecycleVersion: 5,
    updateStateVersion: 3,
    codexUsageIndexVersion: 10,
    hasClaudeUsageIndex: true,
    hasTopModelUsage: true,
    hasExplicitVersions: true,
  },
  {
    tag: "v0.0.49",
    sourceCommit: "36edc48974883c29c79211e9428f3fe946f8242b",
    releaseStatus: "official",
    revision: "349",
    lifecycleVersion: 5,
    updateStateVersion: 3,
    codexUsageIndexVersion: 11,
    hasClaudeUsageIndex: true,
    hasTopModelUsage: true,
    hasExplicitVersions: true,
  },
  {
    tag: "v0.0.51",
    sourceCommit: "42c3deba605e567713434a154fe67cdb998b959f",
    releaseStatus: "official",
    revision: "351",
    lifecycleVersion: 5,
    updateStateVersion: 3,
    codexUsageIndexVersion: 11,
    hasClaudeUsageIndex: true,
    hasTopModelUsage: true,
    hasExplicitVersions: true,
  },
  {
    tag: "v0.0.52",
    sourceCommit: "8ed811ef7043d539a1a2563f4cda10ba21dc2c28",
    releaseStatus: "official",
    revision: "352",
    lifecycleVersion: 5,
    updateStateVersion: 3,
    codexUsageIndexVersion: 11,
    hasClaudeUsageIndex: true,
    hasTopModelUsage: true,
    hasExplicitVersions: true,
  },
  {
    tag: "v0.0.53",
    sourceCommit: "eb9e74ebbc519c4d9f4721d9cbef7d16e845d121",
    releaseStatus: "official",
    revision: "353",
    lifecycleVersion: 5,
    updateStateVersion: 3,
    codexUsageIndexVersion: 11,
    hasClaudeUsageIndex: true,
    hasTopModelUsage: true,
    hasExplicitVersions: true,
  },
  {
    tag: "v0.0.54",
    sourceCommit: "e146a512351ad0a944f9cae2b77ba8c447879121",
    releaseStatus: "official",
    revision: "354",
    lifecycleVersion: 5,
    updateStateVersion: 3,
    codexUsageIndexVersion: 11,
    hasClaudeUsageIndex: true,
    hasTopModelUsage: true,
    hasExplicitVersions: true,
  },
  {
    tag: "v0.0.55",
    sourceCommit: "ae3c63b065ee8a7156954eeacb87f0426a56dac5",
    releaseStatus: "official",
    revision: "355",
    lifecycleVersion: 5,
    updateStateVersion: 3,
    codexUsageIndexVersion: 11,
    hasClaudeUsageIndex: true,
    hasTopModelUsage: true,
    hasExplicitVersions: true,
  },
  {
    tag: "v0.0.56",
    sourceCommit: "1e6218fe52fcc3c403d26e2b1c002f920b118e6c",
    releaseStatus: "official",
    revision: "356",
    lifecycleVersion: 5,
    updateStateVersion: 3,
    codexUsageIndexVersion: 11,
    hasClaudeUsageIndex: true,
    hasTopModelUsage: true,
    hasExplicitVersions: true,
  },
  {
    tag: "v0.0.58",
    sourceCommit: "fe1124d782241874f3c41db2415a418f979028dc",
    releaseStatus: "official",
    revision: "358",
    lifecycleVersion: 5,
    updateStateVersion: 3,
    codexUsageIndexVersion: 11,
    hasClaudeUsageIndex: true,
    hasTopModelUsage: true,
    hasExplicitVersions: true,
  },
  {
    tag: "v0.0.59",
    sourceCommit: "a77c62a21238fc72f82d0ceff1e40a1d9e4d3d49",
    releaseStatus: "official",
    revision: "359",
    lifecycleVersion: 5,
    updateStateVersion: 3,
    codexUsageIndexVersion: 11,
    hasClaudeUsageIndex: true,
    hasTopModelUsage: true,
    hasExplicitVersions: true,
  },
  {
    tag: "v0.0.62",
    sourceCommit: "86608cef55fdf6e29f0b47a685d75ad47b290f9c",
    releaseStatus: "official",
    revision: "362",
    lifecycleVersion: 5,
    updateStateVersion: 3,
    codexUsageIndexVersion: 11,
    hasClaudeUsageIndex: true,
    hasTopModelUsage: true,
    hasExplicitVersions: true,
  },
  {
    tag: "v0.0.64",
    sourceCommit: "e9597a496be8eb2dcad7d94ffc69667253822ff3",
    releaseStatus: "official",
    revision: "364",
    lifecycleVersion: 5,
    updateStateVersion: 3,
    codexUsageIndexVersion: 11,
    hasClaudeUsageIndex: true,
    hasTopModelUsage: true,
    hasExplicitVersions: true,
  },
  {
    tag: "v0.0.66",
    sourceCommit: "bb7431f271bebe8942237cf4f36b2c82cb1875df",
    releaseStatus: "official",
    revision: "366",
    lifecycleVersion: 5,
    updateStateVersion: 3,
    codexUsageIndexVersion: 11,
    hasClaudeUsageIndex: true,
    hasTopModelUsage: true,
    hasExplicitVersions: true,
  },
  {
    tag: "v0.1.0",
    sourceCommit: "1cff4f08aea110689d05d955cde133da475c7db2",
    releaseStatus: "official",
    revision: "367",
    lifecycleVersion: 5,
    updateStateVersion: 3,
    codexUsageIndexVersion: 11,
    hasClaudeUsageIndex: true,
    hasTopModelUsage: true,
    hasExplicitVersions: true,
  },
  {
    tag: "v0.1.1",
    sourceCommit: "a4b11d24baca01c7b967ba765b9e2575df449817",
    releaseStatus: "official",
    revision: "368",
    lifecycleVersion: 5,
    updateStateVersion: 3,
    codexUsageIndexVersion: 11,
    hasClaudeUsageIndex: true,
    hasTopModelUsage: true,
    hasExplicitVersions: true,
  },
  {
    tag: "v0.1.3",
    sourceCommit: "77f5169029f6730c46ff5fa592ba3774c8095040",
    releaseStatus: "official",
    revision: "370",
    lifecycleVersion: 5,
    updateStateVersion: 3,
    codexUsageIndexVersion: 11,
    hasClaudeUsageIndex: true,
    hasTopModelUsage: true,
    hasExplicitVersions: true,
  },
  {
    tag: "v0.2.0",
    sourceCommit: "bc3d44e9848ff5aecc9d54bf86c861665ab3fda2",
    releaseStatus: "official",
    revision: "371",
    lifecycleVersion: 5,
    updateStateVersion: 3,
    codexUsageIndexVersion: 11,
    hasClaudeUsageIndex: true,
    hasTopModelUsage: true,
    hasExplicitVersions: true,
  },
  {
    tag: "v0.3.1",
    sourceCommit: "b46a8126006a58352796432311222f6324c686cd",
    releaseStatus: "official",
    revision: "373",
    lifecycleVersion: 6,
    updateStateVersion: 3,
    codexUsageIndexVersion: 12,
    hasClaudeUsageIndex: true,
    hasTopModelUsage: true,
    hasExplicitVersions: true,
  },
  {
    tag: "v0.3.3",
    sourceCommit: "8e06d0fd88118c806fc1833091140a7126867d31",
    releaseStatus: "official",
    revision: "375",
    lifecycleVersion: 7,
    updateStateVersion: 3,
    codexUsageIndexVersion: 12,
    hasClaudeUsageIndex: true,
    hasTopModelUsage: true,
    hasExplicitVersions: true,
  },
  {
    tag: "v0.3.4",
    sourceCommit: "4322c2ae9f2b209d9f3bac9934a6ea58b8aa179d",
    releaseStatus: "official",
    revision: "376",
    lifecycleVersion: 7,
    updateStateVersion: 3,
    codexUsageIndexVersion: 12,
    hasClaudeUsageIndex: true,
    hasTopModelUsage: true,
    hasExplicitVersions: true,
  },
  {
    tag: "v0.4.0",
    sourceCommit: "d4bdf39624e1edca2c869a9cd657f02388f7d32b",
    releaseStatus: "official",
    revision: "377",
    lifecycleVersion: 7,
    updateStateVersion: 3,
    codexUsageIndexVersion: 12,
    hasClaudeUsageIndex: true,
    hasTopModelUsage: true,
    hasExplicitVersions: true,
  },
  {
    tag: "v0.4.1",
    sourceCommit: "f6b4452fd181516be972127fcdeb7b931cf8e022",
    releaseStatus: "official",
    revision: "378",
    lifecycleVersion: 7,
    updateStateVersion: 3,
    codexUsageIndexVersion: 12,
    hasClaudeUsageIndex: true,
    hasTopModelUsage: true,
    hasExplicitVersions: true,
  },
  {
    tag: "v0.4.2",
    sourceCommit: "c5750bbdb95cca53113fa11e3e0f715a679d1665",
    releaseStatus: "official",
    revision: "379",
    lifecycleVersion: 7,
    updateStateVersion: 3,
    codexUsageIndexVersion: 12,
    hasClaudeUsageIndex: true,
    hasTopModelUsage: true,
    hasExplicitVersions: true,
  },
  {
    tag: "v0.4.3",
    sourceCommit: "1c365852339034b3616eec769a8b4f2cb00edfbd",
    releaseStatus: "official",
    revision: "380",
    lifecycleVersion: 7,
    updateStateVersion: 3,
    codexUsageIndexVersion: 12,
    hasClaudeUsageIndex: true,
    hasTopModelUsage: true,
    hasExplicitVersions: true,
  },
  {
    tag: "v0.4.4",
    sourceCommit: "a1ffe7c0704f920cd26696b18ea68decb8fa7c0f",
    releaseStatus: "official",
    revision: "381",
    lifecycleVersion: 7,
    updateStateVersion: 3,
    codexUsageIndexVersion: 13,
    hasClaudeUsageIndex: true,
    hasTopModelUsage: true,
    hasExplicitVersions: true,
  },
  {
    tag: "v0.4.5",
    sourceCommit: "81761fb8cf0b437d70a539ecf4b0ee3ca27a7bc3",
    releaseStatus: "official",
    revision: "382",
    lifecycleVersion: 7,
    updateStateVersion: 3,
    codexUsageIndexVersion: 13,
    hasClaudeUsageIndex: true,
    hasTopModelUsage: true,
    hasExplicitVersions: true,
  },
  {
    tag: "v0.4.6",
    sourceCommit: "dcdefafd3a5019e0eaede49b0d20662dc6efa8bf",
    releaseStatus: "official",
    revision: "383",
    lifecycleVersion: 7,
    updateStateVersion: 3,
    codexUsageIndexVersion: 13,
    hasClaudeUsageIndex: true,
    hasTopModelUsage: true,
    hasExplicitVersions: true,
  },
  {
    tag: "v0.4.7",
    sourceCommit: "5af50b4842d7a15854dc8f759642ec1dd45e6ee5",
    releaseStatus: "official",
    revision: "384",
    lifecycleVersion: 7,
    updateStateVersion: 3,
    codexUsageIndexVersion: 13,
    hasClaudeUsageIndex: true,
    hasTopModelUsage: true,
    hasExplicitVersions: true,
  },
  {
    tag: "v0.4.8",
    sourceCommit: "60e24e8ad6ee765992d34e0350cddb6ad06cb8b8",
    releaseStatus: "official",
    revision: "385",
    lifecycleVersion: 7,
    updateStateVersion: 3,
    codexUsageIndexVersion: 13,
    hasClaudeUsageIndex: true,
    hasTopModelUsage: true,
    hasExplicitVersions: true,
  },
  {
    tag: "v0.5.0",
    sourceCommit: "8da3a3f9737165c97c52fc4ab78ac01b0e2965fe",
    releaseStatus: "official",
    revision: "388",
    lifecycleVersion: 7,
    updateStateVersion: 3,
    codexUsageIndexVersion: 13,
    hasClaudeUsageIndex: true,
    hasTopModelUsage: true,
    hasExplicitVersions: true,
  },
  {
    tag: "v0.5.1",
    sourceCommit: "ef270d43aa046b142d94a8e8698947e1cbf21865",
    releaseStatus: "official",
    revision: "389",
    lifecycleVersion: 7,
    updateStateVersion: 3,
    codexUsageIndexVersion: 13,
    hasClaudeUsageIndex: true,
    hasTopModelUsage: true,
    hasExplicitVersions: true,
  },
  {
    tag: "v0.5.2",
    sourceCommit: "315bf0882240f28d66e6f9c1fa1f73051c303c31",
    releaseStatus: "official",
    revision: "390",
    lifecycleVersion: 7,
    updateStateVersion: 3,
    codexUsageIndexVersion: 13,
    hasClaudeUsageIndex: true,
    hasTopModelUsage: true,
    hasExplicitVersions: true,
  },
  {
    tag: "v0.5.4",
    sourceCommit: "8ca40c549bac12b326f0f028000e5c9eb8cd1590",
    releaseStatus: "official",
    revision: "392",
    lifecycleVersion: 7,
    updateStateVersion: 3,
    codexUsageIndexVersion: 13,
    hasClaudeUsageIndex: true,
    hasTopModelUsage: true,
    hasExplicitVersions: true,
  },
  {
    tag: "v0.5.5",
    sourceCommit: "candidate",
    releaseStatus: "candidate",
    revision: "393",
    lifecycleVersion: 7,
    updateStateVersion: 3,
    codexUsageIndexVersion: 13,
    hasClaudeUsageIndex: true,
    hasTopModelUsage: true,
    hasExplicitVersions: true,
  },
];

function readModelVersion(definition: FixtureDefinition): 4 | 6 | 7 {
  if (!definition.hasExplicitVersions) {
    return 4;
  }
  return definition.codexUsageIndexVersion >= 7 ? 7 : 6;
}

function readModelContractVersion(definition: FixtureDefinition): 3 | 4 {
  return definition.hasExplicitVersions ? 4 : 3;
}

function databaseFormatFor(definition: FixtureDefinition): number {
  if (!definition.hasExplicitVersions) return definition.lifecycleVersion;
  if (definition.codexUsageIndexVersion >= 13) return 11;
  if (definition.codexUsageIndexVersion >= 12) return 10;
  if (definition.codexUsageIndexVersion >= 11) return 9;
  return definition.codexUsageIndexVersion >= 10 ? 8 : 7;
}

function codexUsageVersion(
  definition: FixtureDefinition,
): FixtureDefinition["codexUsageIndexVersion"] {
  return definition.codexUsageIndexVersion;
}

function claudeUsageVersion(definition: FixtureDefinition): 3 | 7 | 8 | 9 | null {
  if (!definition.hasClaudeUsageIndex) {
    return null;
  }
  if (definition.codexUsageIndexVersion >= 13) return 9;
  if (definition.codexUsageIndexVersion >= 12) return 8;
  return definition.hasExplicitVersions ? 7 : 3;
}

const unavailablePeriods = {
  scanStatus: "unavailable",
  todayScanStatus: "unavailable",
  sevenDayScanStatus: "unavailable",
  thirtyDayScanStatus: "unavailable",
  today: { availability: "unavailable" },
  sevenDays: { availability: "unavailable" },
  thirtyDays: { availability: "unavailable" },
};

function touchGrassId(definition: FixtureDefinition): string {
  return `fixture-public-${definition.tag.slice(1).replaceAll(".", "-")}`;
}

function updateTimestamp(definition: FixtureDefinition): number {
  return 1_700_000_000 + Number.parseInt(definition.revision, 10);
}

function usageOffset(definition: FixtureDefinition): number {
  return Number.parseInt(definition.revision, 10) - 300;
}

function codexUsageFacts(definition: FixtureDefinition): UsageFact[] {
  const offset = usageOffset(definition);
  return [
    {
      day: "2026-01-01",
      observedTokens: 1_000 + offset,
      pricedTokens: 800 + offset,
      costUsd: 1.25,
      complete: true,
      pricingBasis: "synthetic-codex-catalog-v1",
      pricingFingerprint: "synthetic-codex-price-v1",
    },
    {
      day: "2026-01-02",
      observedTokens: 1_200 + offset,
      pricedTokens: 900 + offset,
      costUsd: 1.5,
      complete: false,
      pricingBasis: "synthetic-codex-catalog-v1",
      pricingFingerprint: "synthetic-codex-price-v1",
    },
  ];
}

function claudeUsageFacts(definition: FixtureDefinition): UsageFact[] {
  if (!definition.hasClaudeUsageIndex) return [];
  const offset = usageOffset(definition);
  return [
    {
      day: "2026-01-01",
      observedTokens: 700 + offset,
      pricedTokens: 600 + offset,
      costUsd: 0.75,
      complete: true,
      pricingBasis: "synthetic-claude-catalog-v1",
      pricingFingerprint: "synthetic-claude-price-v1",
    },
    {
      day: "2026-01-02",
      observedTokens: 900 + offset,
      pricedTokens: 700 + offset,
      costUsd: 1,
      complete: false,
      pricingBasis: "synthetic-claude-catalog-v1",
      pricingFingerprint: "synthetic-claude-price-v1",
    },
  ];
}

function providerSettingsAfterUpgrade(definition: FixtureDefinition) {
  return {
    codex: definition.lifecycleVersion < 5,
    claude: true,
  };
}

function snapshot(definition: FixtureDefinition): Record<string, unknown> {
  const codexFacts = codexUsageFacts(definition);
  const codexToday = codexFacts[1];
  const codexTotal = codexFacts.reduce(
    (total, fact) => ({
      tokens: total.tokens + fact.observedTokens,
      cost: total.cost + fact.costUsd,
    }),
    { tokens: 0, cost: 0 },
  );
  const availableTotal = (
    availability: "current" | "stale",
    coverage: "complete" | "partial",
    observedTokens: number,
    costUsd: number,
  ) => ({
    availability,
    evidenceBasis: "locally-derived",
    coverage,
    observedAt: generatedAt,
    observedTokens,
    apiEquivalentCostUsd: costUsd,
    trendPercent: null,
    trendPreviousTokens: null,
    apiEquivalentCostBasis: "synthetic-codex-catalog-v1",
    apiEquivalentCostQuality: "local-only",
  });
  const codexUsage = {
    scanStatus: "complete",
    todayScanStatus: "complete",
    sevenDayScanStatus: "complete",
    thirtyDayScanStatus: "complete",
    today: availableTotal(
      "current",
      codexToday.complete ? "complete" : "partial",
      codexToday.observedTokens,
      codexToday.costUsd,
    ),
    sevenDays: availableTotal("current", "partial", codexTotal.tokens, codexTotal.cost),
    thirtyDays: availableTotal("stale", "partial", codexTotal.tokens, codexTotal.cost),
  };
  const topModelUsage = definition.hasTopModelUsage
    ? { model: "GPT 5.2", observedTokens: codexToday.observedTokens }
    : undefined;
  const provider = (
    name: "codex" | "claude",
    displayName: string,
    usage: Record<string, unknown>,
  ) => {
    const presentation: Record<string, unknown> = {
      provider: name,
      displayName,
      presence: name === "codex" ? "detected" : "unavailable",
      quota: {
        availability: "unavailable",
        provider: name,
        quotaLanes: [],
      },
      usage,
    };
    if (definition.hasTopModelUsage) {
      presentation.topModelUsage = name === "codex" ? topModelUsage : null;
    }
    return presentation;
  };
  const state: Record<string, unknown> = {
    contractVersion: readModelContractVersion(definition),
    generatedAt,
    revision: definition.revision,
    providers: [
      provider("codex", "Codex", codexUsage),
      provider("claude", "Claude", unavailablePeriods),
    ],
    combinedUsage: codexUsage,
    sync: {
      status: "unavailable",
      lastSuccessfulAt: null,
    },
    profile: {
      status: "ready",
      displayName: profileDisplayName,
      touchGrassId: touchGrassId(definition),
    },
  };
  if (definition.hasTopModelUsage) {
    state.topModelUsage = topModelUsage;
  }
  return state;
}

function createLifecycleSchema(database: Database, definition: FixtureDefinition): void {
  database.exec(`
    CREATE TABLE lifecycle_state (
      singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
      bootstrap_completed INTEGER NOT NULL CHECK (bootstrap_completed IN (0, 1)),
      profile_provisioning TEXT NOT NULL CHECK (
        profile_provisioning IN ('not-authorized', 'profile-pending', 'ready')
      ),
      public_participation_authorized INTEGER NOT NULL CHECK (
        public_participation_authorized IN (0, 1)
      ),
      profile_retry_pending INTEGER NOT NULL CHECK (profile_retry_pending IN (0, 1)),
      backfill_window_days INTEGER CHECK (backfill_window_days = 30),
      display_name TEXT CHECK (
        display_name IS NULL OR (length(trim(display_name)) BETWEEN 1 AND 40)
      ),
      touch_grass_id TEXT,
      recovery_disclosure_pending INTEGER NOT NULL DEFAULT 0 CHECK (
        recovery_disclosure_pending IN (0, 1)
      )
    );
  `);
  database
    .query(
      `INSERT INTO lifecycle_state (
         singleton,
         bootstrap_completed,
         profile_provisioning,
         public_participation_authorized,
         profile_retry_pending,
         backfill_window_days,
         display_name,
         touch_grass_id,
         recovery_disclosure_pending
       ) VALUES (1, 1, 'ready', 1, 0, 30, ?1, ?2, 0)`,
    )
    .run(profileDisplayName, touchGrassId(definition));
  if (definition.lifecycleVersion >= 5) {
    database.exec(`
      CREATE TABLE provider_settings (
        provider TEXT PRIMARY KEY CHECK (provider IN ('codex', 'claude')),
        enabled INTEGER NOT NULL CHECK (enabled IN (0, 1))
      );
      INSERT INTO provider_settings (provider, enabled)
      VALUES ('codex', 0), ('claude', 1);
    `);
  }
  if (definition.lifecycleVersion >= 6) {
    database.exec(`
      CREATE TABLE provider_accounts (
        provider TEXT NOT NULL CHECK (provider IN ('codex', 'claude')),
        slot INTEGER NOT NULL CHECK (slot >= 1),
        root TEXT NOT NULL CHECK ((slot = 1 AND root = '') OR (slot > 1 AND root LIKE '/%')),
        connected INTEGER NOT NULL CHECK (connected IN (0, 1)),
        generation INTEGER NOT NULL CHECK (generation >= 1),
        quota_json TEXT,
        reading TEXT NOT NULL CHECK (reading IN ('complete', 'partial', 'failed')),
        PRIMARY KEY (provider, slot)
      ) STRICT;
      INSERT INTO provider_accounts (provider, slot, root, connected, generation, reading)
      VALUES ('codex', 1, '', 1, 1, 'complete'), ('claude', 1, '', 1, 1, 'complete');
    `);
  }
  if (definition.lifecycleVersion >= 7) {
    database.exec(`
      ALTER TABLE provider_accounts ADD COLUMN name TEXT
        CHECK (name IS NULL OR length(trim(name)) BETWEEN 1 AND 32);
      ALTER TABLE provider_accounts ADD COLUMN managed INTEGER NOT NULL DEFAULT 0
        CHECK (managed = 0 OR (managed = 1 AND slot > 1));
      ALTER TABLE provider_accounts ADD COLUMN selected INTEGER NOT NULL DEFAULT 0
        CHECK (selected = 0 OR (selected = 1 AND connected = 1));
    `);
  }
  database.exec(`PRAGMA user_version = ${definition.lifecycleVersion}`);
}

function createReadModelSchema(database: Database, definition: FixtureDefinition): void {
  const schemaVersion = readModelVersion(definition);
  const contractVersion = readModelContractVersion(definition);
  database.exec(`
    CREATE TABLE sanitized_desktop_state (
      singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
      schema_version INTEGER NOT NULL CHECK (schema_version = ${schemaVersion}),
      contract_version INTEGER NOT NULL CHECK (contract_version = ${contractVersion}),
      revision TEXT NOT NULL CHECK (
        length(revision) > 0 AND revision NOT GLOB '*[^0-9]*'
      ),
      snapshot_json TEXT NOT NULL
    );
  `);
  database
    .query(
      `INSERT INTO sanitized_desktop_state (
         singleton, schema_version, contract_version, revision, snapshot_json
       ) VALUES (1, ?1, ?2, ?3, ?4)`,
    )
    .run(schemaVersion, contractVersion, definition.revision, JSON.stringify(snapshot(definition)));
  setModuleVersion(database, "sanitized-desktop-state", schemaVersion);
}

function createCodexUsageSchema(database: Database, definition: FixtureDefinition): void {
  const accountMetaTimestampColumn =
    definition.codexUsageIndexVersion >= 8 ? "refreshed_at" : "observed_at";
  const accountDayTimestampColumn =
    definition.codexUsageIndexVersion >= 8 ? ",\n      observed_at TEXT NOT NULL" : "";
  const activeTurnColumn = definition.hasExplicitVersions ? ",\n      active_turn_id TEXT" : "";
  const versionNineFileColumns =
    definition.codexUsageIndexVersion >= 9
      ? `,
      task_counter_reset_pending INTEGER NOT NULL DEFAULT 0,
      provider_ordinal_mode TEXT NOT NULL DEFAULT 'unknown'${definition.codexUsageIndexVersion >= 11 ? ", response_cursor TEXT" : ""}`
      : "";
  const currentFileColumns = definition.hasExplicitVersions
    ? `,
      lineage_mode TEXT NOT NULL DEFAULT 'unknown',
      leaf_session_id TEXT,
      parent_session_id TEXT,
      parent_identity_explicit INTEGER NOT NULL DEFAULT 0,
      fork_timestamp_ns INTEGER,
      embedded_ancestor_seen INTEGER NOT NULL DEFAULT 0,
      lineage_invalid INTEGER NOT NULL DEFAULT 0,
      parent_dependency_key TEXT,
      parent_baseline_input INTEGER,
      parent_baseline_cached_input INTEGER,
      parent_baseline_cache_write_input INTEGER,
      parent_baseline_output INTEGER,
      parent_baseline_reasoning_output INTEGER,
      parent_baseline_total INTEGER,
      last_turn_context_is_first INTEGER NOT NULL DEFAULT 0,
      last_turn_context_ordinal INTEGER,
      marker_based_boundary INTEGER NOT NULL DEFAULT 0,
      marker_candidate_invalidated INTEGER NOT NULL DEFAULT 0,
      marker_local_confirmation INTEGER,
      accounting_ready INTEGER NOT NULL DEFAULT 0,
      parser_error_seen INTEGER NOT NULL DEFAULT 0,
      snapshot_last_timestamp_ns INTEGER,
      snapshot_timestamp_regressed INTEGER NOT NULL DEFAULT 0${versionNineFileColumns}`
    : "";
  const pricingModeColumn = definition.hasExplicitVersions
    ? `,
      pricing_mode TEXT NOT NULL CHECK(pricing_mode IN ('standard', 'fast'))`
    : "";
  const fileTurnDayColumn =
    definition.codexUsageIndexVersion >= 7 ? ",\n        day TEXT NOT NULL" : "";
  const fileTurnPrimaryKey =
    definition.codexUsageIndexVersion >= 7
      ? "PRIMARY KEY (path, turn_id, day)"
      : "PRIMARY KEY (path, turn_id)";
  const currentCodexObjects = definition.hasExplicitVersions
    ? `
      CREATE TABLE codex_usage_file_turns (
        path TEXT NOT NULL,
        turn_id TEXT NOT NULL${fileTurnDayColumn},
        ${fileTurnPrimaryKey},
        FOREIGN KEY(path) REFERENCES codex_usage_files(path) ON DELETE CASCADE
      );
      CREATE TABLE codex_usage_fast_turns (
        turn_id TEXT PRIMARY KEY NOT NULL,
        model TEXT
      );
      CREATE TABLE codex_usage_token_snapshots (
        path TEXT NOT NULL,
        record_ordinal INTEGER NOT NULL,
        timestamp_ns INTEGER NOT NULL,
        input_tokens INTEGER NOT NULL,
        cached_input_tokens INTEGER NOT NULL,
        cache_write_input_tokens INTEGER NOT NULL,
        output_tokens INTEGER NOT NULL,
        reasoning_output_tokens INTEGER NOT NULL,
        total_tokens INTEGER NOT NULL,
        PRIMARY KEY (path, record_ordinal),
        FOREIGN KEY(path) REFERENCES codex_usage_files(path) ON DELETE CASCADE
      );
      CREATE INDEX codex_usage_file_turns_by_turn_id
        ON codex_usage_file_turns(turn_id);
      CREATE INDEX codex_usage_files_by_leaf_session
        ON codex_usage_files(leaf_session_id);
      CREATE INDEX codex_usage_snapshots_by_path_timestamp
        ON codex_usage_token_snapshots(path, timestamp_ns, record_ordinal);
    `
    : "";
  database.exec(`
    CREATE TABLE codex_usage_index_meta (
      key TEXT PRIMARY KEY NOT NULL,
      value TEXT NOT NULL
    );
    CREATE TABLE codex_account_usage_meta (
      singleton INTEGER PRIMARY KEY NOT NULL CHECK(singleton = 1),
      ${accountMetaTimestampColumn} TEXT NOT NULL
    );
    CREATE TABLE codex_account_usage_days (
      day TEXT PRIMARY KEY NOT NULL,
      tokens INTEGER NOT NULL${accountDayTimestampColumn}
    );
    CREATE TABLE codex_usage_files (
      path TEXT PRIMARY KEY NOT NULL,
      file_identity TEXT NOT NULL,
      size_bytes INTEGER NOT NULL,
      modified_ns INTEGER NOT NULL,
      parsed_offset INTEGER NOT NULL,
      parsed_prefix_anchor TEXT,
      parser_version INTEGER NOT NULL,
      completion_state TEXT NOT NULL,
      deferred_until_day TEXT,
      active_model TEXT${activeTurnColumn},
      baseline_is_inherited INTEGER,
      history_start_ordinal INTEGER,
      record_ordinal INTEGER NOT NULL DEFAULT 0,
      usage_excluded INTEGER NOT NULL DEFAULT 0,
      schema_supported INTEGER NOT NULL,
      previous_input INTEGER,
      previous_cached_input INTEGER,
      previous_cache_write_input INTEGER,
      previous_output INTEGER,
      previous_reasoning_output INTEGER,
      previous_total INTEGER${currentFileColumns}
    );
    CREATE TABLE codex_usage_file_model_days (
      path TEXT NOT NULL,
      day TEXT NOT NULL,
      model TEXT NOT NULL,
      pricing_input_tokens INTEGER NOT NULL${pricingModeColumn},
      input_tokens INTEGER NOT NULL,
      cached_input_tokens INTEGER NOT NULL,
      cache_write_input_tokens INTEGER NOT NULL,
      output_tokens INTEGER NOT NULL,
      reasoning_output_tokens INTEGER NOT NULL,
      observed_tokens INTEGER NOT NULL,
      cost_usd REAL,
      pricing_basis TEXT,
      pricing_fingerprint TEXT,
      complete INTEGER NOT NULL,
      observed_through TEXT NOT NULL,
      PRIMARY KEY (
        path, day, model, pricing_input_tokens${
          definition.hasExplicitVersions ? ", pricing_mode" : ""
        }
      ),
      FOREIGN KEY(path) REFERENCES codex_usage_files(path) ON DELETE CASCADE
    );
    CREATE TABLE codex_usage_file_days (
      path TEXT NOT NULL,
      day TEXT NOT NULL,
      observed_tokens INTEGER NOT NULL,
      priced_tokens INTEGER NOT NULL,
      cost_usd REAL NOT NULL,
      complete INTEGER NOT NULL,
      observed_through TEXT NOT NULL,
      priced_observed_through TEXT,
      pricing_fingerprint TEXT,
      PRIMARY KEY (path, day),
      FOREIGN KEY(path) REFERENCES codex_usage_files(path) ON DELETE CASCADE
    );
    CREATE INDEX codex_usage_model_days_by_day
      ON codex_usage_file_model_days(day);
    CREATE INDEX codex_usage_unpriced_model_days
      ON codex_usage_file_model_days(day, model, cache_write_input_tokens)
      WHERE cost_usd IS NULL;
    ${currentCodexObjects}
  `);
  if (definition.codexUsageIndexVersion >= 12) {
    database.exec(`
      CREATE TABLE codex_usage_file_work (
        path TEXT NOT NULL,
        day TEXT NOT NULL,
        key TEXT NOT NULL,
        tokens INTEGER NOT NULL,
        PRIMARY KEY(path, day, key),
        FOREIGN KEY(path) REFERENCES codex_usage_files(path) ON DELETE CASCADE
      );
      CREATE TABLE usage_contributions (
        provider TEXT NOT NULL CHECK(provider IN ('codex', 'claude')),
        day TEXT NOT NULL,
        key TEXT NOT NULL CHECK(length(key) = 64),
        tokens INTEGER NOT NULL CHECK(tokens >= 0),
        account INTEGER NOT NULL CHECK(account IN (0, 1)),
        pending INTEGER NOT NULL DEFAULT 1 CHECK(pending IN (0, 1)),
        PRIMARY KEY(provider, day, key)
      ) STRICT;
      CREATE INDEX usage_contributions_pending
        ON usage_contributions(pending, day, provider, key);
    `);
  }
  if (definition.codexUsageIndexVersion >= 13) {
    database.exec(`
      CREATE TABLE codex_usage_account_sources (
        slot INTEGER NOT NULL,
        day TEXT NOT NULL,
        key TEXT NOT NULL,
        PRIMARY KEY(slot, day, key)
      ) STRICT;
    `);
  }
  setModuleVersion(database, "codex-usage-index", codexUsageVersion(definition));

  const path = `fixture-codex-session-${definition.tag}`;
  const currentFileInsertColumns = definition.hasExplicitVersions
    ? ", lineage_mode, accounting_ready"
    : "";
  const currentFileInsertValues = definition.hasExplicitVersions ? ", 'root', 1" : "";
  database
    .query(
      `INSERT INTO codex_usage_files (
         path, file_identity, size_bytes, modified_ns, parsed_offset,
         parsed_prefix_anchor, parser_version, completion_state, schema_supported
         ${currentFileInsertColumns}
       ) VALUES (
         ?1, ?2, 4096, 1700000000, 4096, ?3, 8, 'complete', 1
         ${currentFileInsertValues}
       )`,
    )
    .run(
      path,
      `fixture-codex-identity-${definition.tag}`,
      `fixture-codex-anchor-${definition.tag}`,
    );
  database
    .query(
      `INSERT INTO codex_account_usage_meta(singleton, ${accountMetaTimestampColumn})
       VALUES (1, ?1)`,
    )
    .run(generatedAt);
  const modelDay = database.query(
    `INSERT INTO codex_usage_file_model_days (
       path, day, model, pricing_input_tokens${
         definition.hasExplicitVersions ? ", pricing_mode" : ""
       }, input_tokens,
       cached_input_tokens, cache_write_input_tokens, output_tokens,
       reasoning_output_tokens, observed_tokens, cost_usd, pricing_basis,
       pricing_fingerprint, complete, observed_through
     ) VALUES (
       ?1, ?2, 'gpt-5.2', ?3${
         definition.hasExplicitVersions ? ", 'standard'" : ""
       }, ?4, 100, 50, 100, 50, ?5, ?6, ?7, ?8, ?9, ?10
     )`,
  );
  const fileDay = database.query(
    `INSERT INTO codex_usage_file_days (
       path, day, observed_tokens, priced_tokens, cost_usd, complete,
       observed_through, priced_observed_through, pricing_fingerprint
     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7, ?8)`,
  );
  const accountDay = database.query(
    definition.codexUsageIndexVersion >= 8
      ? `INSERT INTO codex_account_usage_days(day, tokens, observed_at)
         VALUES (?1, ?2, ?3)`
      : `INSERT INTO codex_account_usage_days(day, tokens) VALUES (?1, ?2)`,
  );
  for (const fact of codexUsageFacts(definition)) {
    modelDay.run(
      path,
      fact.day,
      fact.pricedTokens,
      fact.observedTokens - 300,
      fact.observedTokens,
      fact.costUsd,
      fact.pricingBasis,
      fact.pricingFingerprint,
      Number(fact.complete),
      `${fact.day}T23:59:59Z`,
    );
    fileDay.run(
      path,
      fact.day,
      fact.observedTokens,
      fact.pricedTokens,
      fact.costUsd,
      Number(fact.complete),
      `${fact.day}T23:59:59Z`,
      fact.pricingFingerprint,
    );
    if (definition.codexUsageIndexVersion >= 8) {
      accountDay.run(fact.day, fact.observedTokens + 100, generatedAt);
    } else {
      accountDay.run(fact.day, fact.observedTokens + 100);
    }
    if (definition.codexUsageIndexVersion >= 13) {
      const accountKey = createHash("sha256")
        .update(`touchgrassbar/usage/v1\0codex-account\0${fact.day}\0fixture-account`)
        .digest("hex");
      database
        .query(
          `INSERT INTO usage_contributions (provider, day, key, tokens, account, pending)
           SELECT 'codex', day, ?1, tokens, 1, 0 FROM codex_account_usage_days WHERE day = ?2`,
        )
        .run(accountKey, fact.day);
    }
  }
  if (definition.codexUsageIndexVersion >= 13) {
    database.exec(`
      INSERT INTO codex_usage_account_sources (slot, day, key)
      SELECT 1, day, key FROM usage_contributions WHERE provider = 'codex' AND account = 1;
    `);
  }
}

function createClaudeUsageSchema(database: Database, definition: FixtureDefinition): void {
  const aggregateAppliedColumn = definition.hasExplicitVersions
    ? `,
      aggregate_applied INTEGER NOT NULL DEFAULT 1
        CHECK (aggregate_applied IN (0, 1))`
    : "";
  const modeledCostColumn = definition.hasExplicitVersions
    ? `,
      cost_modeled INTEGER NOT NULL DEFAULT 0
        CHECK (cost_modeled IN (0, 1))`
    : "";
  const correctionColumns = definition.hasExplicitVersions
    ? `,
      correction_provenance TEXT,
      correction_source_revision INTEGER,
      CHECK (
        (
          correction_provenance IS NULL
          AND correction_source_revision IS NULL
        ) OR (
          correction_provenance = 'parser-correction'
          AND correction_source_revision >= 1
          AND correction_source_revision <= revision
        )
      )`
    : "";
  database.exec(`
    CREATE TABLE claude_usage_index_meta (
      key TEXT PRIMARY KEY NOT NULL,
      value TEXT NOT NULL
    );
    CREATE TABLE claude_usage_files (
      path TEXT PRIMARY KEY NOT NULL,
      file_identity TEXT NOT NULL,
      size_bytes INTEGER NOT NULL,
      modified_ns INTEGER NOT NULL,
      parsed_offset INTEGER NOT NULL,
      resume_anchor TEXT,
      parser_version INTEGER NOT NULL,
      completion_state TEXT NOT NULL
    );
    CREATE TABLE claude_usage_messages (
      frame_key TEXT PRIMARY KEY NOT NULL,
      supersedes_frame_key TEXT,
      message_key TEXT NOT NULL,
      day TEXT NOT NULL,
      observed_at TEXT NOT NULL,
      model TEXT NOT NULL,
      input_tokens INTEGER NOT NULL,
      cache_creation_input_tokens INTEGER NOT NULL,
      cache_read_input_tokens INTEGER NOT NULL,
      output_tokens INTEGER NOT NULL,
      cache_creation_5m_input_tokens INTEGER,
      cache_creation_1h_input_tokens INTEGER,
      service_tier TEXT,
      inference_geo TEXT,
      speed TEXT,
      web_search_requests INTEGER,
      web_fetch_requests INTEGER,
      code_execution_requests INTEGER,
      has_unknown_paid_server_tool INTEGER NOT NULL,
      observed_tokens INTEGER NOT NULL,
      complete INTEGER NOT NULL,
      parser_version INTEGER NOT NULL
    );
    CREATE INDEX claude_usage_messages_by_day
      ON claude_usage_messages(day);
    CREATE INDEX claude_usage_messages_by_message
      ON claude_usage_messages(message_key);
    CREATE INDEX claude_usage_messages_by_superseded_frame
      ON claude_usage_messages(supersedes_frame_key);
    CREATE TABLE claude_usage_frames (
      frame_key TEXT PRIMARY KEY NOT NULL,
      day TEXT NOT NULL,
      observed_at TEXT NOT NULL,
      parser_version INTEGER NOT NULL
    );
    CREATE INDEX claude_usage_frames_by_day
      ON claude_usage_frames(day);
    CREATE TABLE claude_usage_message_supersedes (
      replacement_frame_key TEXT NOT NULL,
      superseded_frame_key TEXT NOT NULL,
      parser_version INTEGER NOT NULL${aggregateAppliedColumn},
      PRIMARY KEY(replacement_frame_key, superseded_frame_key),
      FOREIGN KEY(replacement_frame_key)
        REFERENCES claude_usage_frames(frame_key) ON DELETE CASCADE
    );
    CREATE INDEX claude_usage_supersedes_by_superseded_frame
      ON claude_usage_message_supersedes(superseded_frame_key, parser_version);
    CREATE TABLE claude_usage_daily (
      day TEXT PRIMARY KEY NOT NULL,
      observed_tokens INTEGER NOT NULL,
      coverage TEXT NOT NULL CHECK (coverage IN ('complete', 'partial')),
      observed_through TEXT NOT NULL,
      revision INTEGER NOT NULL CHECK (revision >= 1),
      priced_tokens INTEGER NOT NULL DEFAULT 0,
      cost_usd REAL${modeledCostColumn},
      pricing_basis TEXT,
      pricing_fingerprint TEXT${correctionColumns}
    );
  `);
  const schemaVersion = claudeUsageVersion(definition);
  if (schemaVersion === null) {
    throw new Error("Claude usage schema is not available for this fixture.");
  }
  if (schemaVersion >= 8) {
    database.exec("ALTER TABLE claude_usage_messages ADD COLUMN work_key TEXT");
  }
  if (schemaVersion >= 9) {
    database.exec(`
      CREATE TABLE claude_usage_frame_sources (
        frame_key TEXT NOT NULL,
        path TEXT NOT NULL,
        PRIMARY KEY(frame_key, path),
        FOREIGN KEY(frame_key) REFERENCES claude_usage_frames(frame_key) ON DELETE CASCADE
      ) STRICT;
    `);
  }
  setModuleVersion(database, "claude-usage-index", schemaVersion);

  const path = `fixture-claude-session-${definition.tag}`;
  const facts = claudeUsageFacts(definition);
  database
    .query(
      `INSERT INTO claude_usage_index_meta(key, value)
       VALUES ('usage_aggregate_parser_version', '4')`,
    )
    .run();
  database
    .query(
      `INSERT INTO claude_usage_files (
         path, file_identity, size_bytes, modified_ns, parsed_offset,
         resume_anchor, parser_version, completion_state
       ) VALUES (?1, ?2, 4096, 1700000000, 4096, ?3, 4, 'complete')`,
    )
    .run(
      path,
      `fixture-claude-identity-${definition.tag}`,
      `fixture-claude-anchor-${definition.tag}`,
    );
  const frame = database.query(
    `INSERT INTO claude_usage_frames(frame_key, day, observed_at, parser_version)
     VALUES (?1, ?2, ?3, 4)`,
  );
  const message = database.query(
    `INSERT INTO claude_usage_messages (
       frame_key, supersedes_frame_key, message_key, day, observed_at, model,
       input_tokens, cache_creation_input_tokens, cache_read_input_tokens,
       output_tokens, cache_creation_5m_input_tokens,
       cache_creation_1h_input_tokens, service_tier, inference_geo, speed,
       web_search_requests, web_fetch_requests, code_execution_requests,
       has_unknown_paid_server_tool, observed_tokens, complete, parser_version
     ) VALUES (
       ?1, ?2, ?3, ?4, ?5, 'claude-sonnet-4', ?6, 100, 50, 100,
       50, 50, 'standard', 'global', 'standard', 0, 0, 0, 0, ?7, ?8, 4
     )`,
  );
  const daily = database.query(
    `INSERT INTO claude_usage_daily (
       day, observed_tokens, coverage, observed_through, revision,
       priced_tokens, cost_usd${
         definition.hasExplicitVersions ? ", cost_modeled" : ""
       }, pricing_basis, pricing_fingerprint
     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7${definition.hasExplicitVersions ? ", 0" : ""}, ?8, ?9)`,
  );
  for (const [index, fact] of facts.entries()) {
    const frameKey = `fixture-claude-frame-${definition.tag}-${index + 1}`;
    const previousFrame = index === 0 ? null : `fixture-claude-frame-${definition.tag}-${index}`;
    frame.run(frameKey, fact.day, `${fact.day}T23:59:59Z`);
    message.run(
      frameKey,
      previousFrame,
      `fixture-claude-message-${definition.tag}`,
      fact.day,
      `${fact.day}T23:59:59Z`,
      fact.observedTokens - 250,
      fact.observedTokens,
      Number(fact.complete),
    );
    daily.run(
      fact.day,
      fact.observedTokens,
      fact.complete ? "complete" : "partial",
      `${fact.day}T23:59:59Z`,
      index + 1,
      fact.pricedTokens,
      fact.costUsd,
      fact.pricingBasis,
      fact.pricingFingerprint,
    );
  }
  if (schemaVersion >= 9) {
    database
      .query(
        `INSERT INTO claude_usage_frame_sources (frame_key, path)
         SELECT frame_key, ?1 FROM claude_usage_frames`,
      )
      .run(claudeRootDigest);
  }
  database
    .query(
      `INSERT INTO claude_usage_message_supersedes (
         replacement_frame_key, superseded_frame_key, parser_version${
           definition.hasExplicitVersions ? ", aggregate_applied" : ""
         }
       ) VALUES (?1, ?2, 4${definition.hasExplicitVersions ? ", 1" : ""})`,
    )
    .run(`fixture-claude-frame-${definition.tag}-2`, `fixture-claude-frame-${definition.tag}-1`);
}

function createUsageSyncSchema(database: Database, definition: FixtureDefinition): void {
  const profileCompletionColumn =
    readModelVersion(definition) >= 7
      ? `,
      profile_backfill_completed INTEGER NOT NULL DEFAULT 0 CHECK(
        profile_backfill_completed IN (0, 1)
        AND (profile_backfill_completed = 0 OR active_generation = 1)
      )`
      : "";
  database.exec(`
    CREATE TABLE usage_sync_generations (
      active_generation INTEGER PRIMARY KEY,
      queue_state TEXT NOT NULL
        CHECK(queue_state IN ('active', 'blocked', 'abandoned')),
      CHECK(active_generation >= 1 AND active_generation <= 9007199254740991)
    ) STRICT;
    CREATE TABLE usage_sync_daily_aggregates (
      active_generation INTEGER NOT NULL,
      provider TEXT NOT NULL CHECK(provider IN ('codex', 'claude')),
      ranking_day TEXT NOT NULL CHECK(length(ranking_day) = 10),
      revision INTEGER NOT NULL
        CHECK(revision >= 1 AND revision <= 9007199254740991),
      aggregate_json TEXT NOT NULL CHECK(length(aggregate_json) <= 4096),
      PRIMARY KEY(active_generation, provider, ranking_day),
      FOREIGN KEY(active_generation)
        REFERENCES usage_sync_generations(active_generation)
    ) STRICT;
    CREATE TABLE usage_sync_generation_baselines (
      active_generation INTEGER NOT NULL,
      provider TEXT NOT NULL CHECK(provider IN ('codex', 'claude')),
      ranking_day TEXT NOT NULL CHECK(length(ranking_day) = 10),
      aggregate_json TEXT NOT NULL CHECK(length(aggregate_json) <= 4096),
      PRIMARY KEY(active_generation, provider, ranking_day),
      FOREIGN KEY(active_generation)
        REFERENCES usage_sync_generations(active_generation)
    ) STRICT;
    CREATE TABLE usage_sync_generation_activations (
      active_generation INTEGER PRIMARY KEY,
      ranking_day TEXT NOT NULL CHECK(length(ranking_day) = 10),
      activated_at INTEGER NOT NULL
        CHECK(activated_at >= 0 AND activated_at <= 9007199254740991)${profileCompletionColumn},
      FOREIGN KEY(active_generation)
        REFERENCES usage_sync_generations(active_generation)
    ) STRICT;
    CREATE TABLE usage_sync_latest_outbox (
      active_generation INTEGER NOT NULL,
      provider TEXT NOT NULL CHECK(provider IN ('codex', 'claude')),
      ranking_day TEXT NOT NULL CHECK(length(ranking_day) = 10),
      revision INTEGER NOT NULL
        CHECK(revision >= 1 AND revision <= 9007199254740991),
      snapshot_json TEXT NOT NULL CHECK(length(snapshot_json) <= 4096),
      correction_reason TEXT CHECK(
        correction_reason IS NULL OR correction_reason IN (
          'provider-replacement', 'parser-correction'
        )
      ),
      correction_revision INTEGER,
      queue_state TEXT NOT NULL
        CHECK(queue_state IN ('active', 'blocked', 'abandoned')),
      CHECK(
        (correction_reason IS NULL AND correction_revision IS NULL)
        OR (
          correction_reason IS NOT NULL
          AND correction_revision IS NOT NULL
          AND correction_revision >= 1
          AND correction_revision <= revision
          AND correction_revision <= 9007199254740991
        )
      ),
      PRIMARY KEY(active_generation, provider, ranking_day),
      FOREIGN KEY(active_generation)
        REFERENCES usage_sync_generations(active_generation)
    ) STRICT;
    CREATE INDEX usage_sync_latest_outbox_pending
      ON usage_sync_latest_outbox(
        active_generation, queue_state, ranking_day, provider
      );
    CREATE TABLE usage_sync_transfer_day_carryovers (
      active_generation INTEGER NOT NULL,
      provider TEXT NOT NULL CHECK(provider IN ('codex', 'claude')),
      ranking_day TEXT NOT NULL CHECK(length(ranking_day) = 10),
      carryover_kind TEXT NOT NULL CHECK(carryover_kind IN (
        'delayed-installation-marker', 'pending-segment'
      )),
      PRIMARY KEY(active_generation, provider, ranking_day),
      FOREIGN KEY(active_generation, provider, ranking_day)
        REFERENCES usage_sync_latest_outbox(
          active_generation, provider, ranking_day
        ) ON DELETE CASCADE
    ) STRICT;
    CREATE TABLE usage_sync_terminal_conflicts (
      active_generation INTEGER NOT NULL,
      provider TEXT NOT NULL CHECK(provider IN ('codex', 'claude')),
      ranking_day TEXT NOT NULL CHECK(length(ranking_day) = 10),
      revision INTEGER NOT NULL
        CHECK(revision >= 1 AND revision <= 9007199254740991),
      PRIMARY KEY(active_generation, provider, ranking_day, revision),
      FOREIGN KEY(active_generation)
        REFERENCES usage_sync_generations(active_generation)
    ) STRICT;
    CREATE TABLE usage_sync_provider_settings_outbox (
      active_generation INTEGER PRIMARY KEY,
      revision INTEGER NOT NULL
        CHECK(revision >= 1 AND revision <= 9007199254740991),
      codex_enabled INTEGER NOT NULL CHECK(codex_enabled IN (0, 1)),
      claude_enabled INTEGER NOT NULL CHECK(claude_enabled IN (0, 1)),
      delivery_state TEXT NOT NULL
        CHECK(delivery_state IN ('pending', 'synced', 'blocked', 'abandoned')),
      FOREIGN KEY(active_generation)
        REFERENCES usage_sync_generations(active_generation)
    ) STRICT;
    CREATE TABLE usage_sync_correction_lineage (
      provider TEXT NOT NULL CHECK(provider IN ('codex', 'claude')),
      ranking_day TEXT NOT NULL CHECK(length(ranking_day) = 10),
      source_revision INTEGER NOT NULL
        CHECK(source_revision >= 1 AND source_revision <= 9007199254740991),
      reason TEXT NOT NULL CHECK(reason = 'parser-correction'),
      consumed_generation INTEGER CHECK(
        consumed_generation IS NULL OR (
          consumed_generation >= 1
          AND consumed_generation <= 9007199254740991
        )
      ),
      PRIMARY KEY(provider, ranking_day)
    ) STRICT;
  `);
}

function createUpdateStateSchema(database: Database, definition: FixtureDefinition): void {
  const automaticChecksColumn =
    definition.updateStateVersion >= 2
      ? `automatic_checks_enabled INTEGER NOT NULL DEFAULT 1 CHECK (
           automatic_checks_enabled IN (0, 1)
         ),`
      : "";
  const storageTable =
    definition.updateStateVersion === 3
      ? "touchgrassbar_update_state_v3"
      : "touchgrassbar_update_state";
  database.exec(`
    CREATE TABLE ${storageTable} (
      singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
      ${automaticChecksColumn}
      last_automatic_check_at INTEGER,
      offered_version TEXT CHECK (
        offered_version IS NULL OR length(offered_version) BETWEEN 1 AND 64
      ),
      minimum_required_version TEXT CHECK (
        minimum_required_version IS NULL OR
        length(minimum_required_version) BETWEEN 1 AND 64
      )
    );
  `);
  const timestamp = updateTimestamp(definition);
  if (definition.updateStateVersion >= 2) {
    database
      .query(
        `INSERT INTO ${storageTable} (
           singleton,
           automatic_checks_enabled,
           last_automatic_check_at,
           offered_version,
           minimum_required_version
         ) VALUES (1, 0, ?1, '0.0.9', '0.0.3')`,
      )
      .run(timestamp);
  } else {
    database
      .query(
        `INSERT INTO ${storageTable} (
           singleton,
           last_automatic_check_at,
           offered_version,
           minimum_required_version
         ) VALUES (1, ?1, '0.0.9', '0.0.3')`,
      )
      .run(timestamp);
  }
  if (definition.updateStateVersion === 3) {
    database.exec(`
      CREATE VIEW touchgrassbar_update_state AS
        SELECT singleton, automatic_checks_enabled, last_automatic_check_at,
               offered_version, minimum_required_version
        FROM touchgrassbar_update_state_v3;
    `);
  }
}

function setModuleVersion(database: Database, module: string, version: number): void {
  database
    .query(
      `INSERT INTO touchgrassbar_schema_versions(module, version)
       VALUES (?1, ?2)`,
    )
    .run(module, version);
}

function scalarValue(row: unknown): unknown {
  if (row === null || typeof row !== "object") {
    return undefined;
  }
  return Object.values(row)[0];
}

function checkDatabase(databasePath: string): void {
  const database = new Database(databasePath, { readonly: true, strict: true });
  try {
    const integrity = scalarValue(database.query("PRAGMA integrity_check").get());
    if (integrity !== "ok") {
      throw new Error(`Fixture integrity check failed: ${databasePath}`);
    }
    if (database.query("PRAGMA foreign_key_check").all().length !== 0) {
      throw new Error(`Fixture foreign key check failed: ${databasePath}`);
    }
  } finally {
    database.close();
  }
}

function stringRows(database: Database, sql: string): string[] {
  return database
    .query(sql)
    .all()
    .map((row) => String(scalarValue(row)));
}

function storedUsageFacts(database: Database, provider: "codex" | "claude"): UsageFact[] {
  const rows =
    provider === "codex"
      ? database
          .query(
            `SELECT daily.day, daily.observed_tokens, daily.priced_tokens,
                    daily.cost_usd, daily.complete, model.pricing_basis,
                    daily.pricing_fingerprint
             FROM codex_usage_file_days AS daily
             JOIN codex_usage_file_model_days AS model
               ON model.path = daily.path AND model.day = daily.day
             ORDER BY daily.day`,
          )
          .all()
      : database
          .query(
            `SELECT day, observed_tokens, priced_tokens, cost_usd,
                    coverage = 'complete' AS complete, pricing_basis,
                    pricing_fingerprint
             FROM claude_usage_daily ORDER BY day`,
          )
          .all();
  return rows.map((row) => {
    const value = row as Record<string, unknown>;
    return {
      day: String(value.day),
      observedTokens: Number(value.observed_tokens),
      pricedTokens: Number(value.priced_tokens),
      costUsd: Number(value.cost_usd),
      complete: Boolean(value.complete),
      pricingBasis: String(value.pricing_basis),
      pricingFingerprint: String(value.pricing_fingerprint),
    };
  });
}

function validateFixtureContents(
  databasePath: string,
  definition: FixtureDefinition,
  entry: FixtureManifestEntry,
): void {
  if (entry.database !== `${definition.tag}/${databaseName}`) {
    throw new Error(`The database path is wrong for ${definition.tag}.`);
  }
  if (
    entry.sourceCommit !== definition.sourceCommit ||
    entry.releaseStatus !== definition.releaseStatus
  ) {
    throw new Error(`The source identity is wrong for ${definition.tag}.`);
  }
  const database = new Database(databasePath, { readonly: true, strict: true });
  try {
    const databaseFormat = Number(scalarValue(database.query("PRAGMA user_version").get()));
    const expectedDatabaseFormat = databaseFormatFor(definition);
    if (databaseFormat !== expectedDatabaseFormat) {
      throw new Error(`The database format is wrong for ${definition.tag}.`);
    }
    const tables = stringRows(
      database,
      `SELECT name FROM sqlite_schema
       WHERE type = 'table' AND name NOT LIKE 'sqlite_%'
       ORDER BY name`,
    );
    const expectedTables = [
      "codex_account_usage_days",
      "codex_account_usage_meta",
      "codex_usage_file_days",
      "codex_usage_file_model_days",
      "codex_usage_files",
      "codex_usage_index_meta",
      "lifecycle_state",
      "sanitized_desktop_state",
      "touchgrassbar_schema_versions",
    ];
    if (definition.codexUsageIndexVersion >= 13) {
      expectedTables.push("codex_usage_account_sources");
    }
    if (definition.codexUsageIndexVersion >= 12) {
      expectedTables.push("codex_usage_file_work", "usage_contributions");
    }
    if (definition.codexUsageIndexVersion >= 10)
      expectedTables.push("codex_usage_file_model_hours");
    expectedTables.push(
      definition.updateStateVersion === 3
        ? "touchgrassbar_update_state_v3"
        : "touchgrassbar_update_state",
    );
    if (definition.lifecycleVersion >= 5) {
      expectedTables.push("provider_settings");
      if (definition.lifecycleVersion >= 6) expectedTables.push("provider_accounts");
    }
    const expectedClaudeVersion = claudeUsageVersion(definition);
    if (expectedClaudeVersion !== null) {
      if (expectedClaudeVersion >= 9) expectedTables.push("claude_usage_frame_sources");
      expectedTables.push(
        "claude_usage_daily",
        "claude_usage_files",
        "claude_usage_frames",
        "claude_usage_index_meta",
        "claude_usage_message_supersedes",
        "claude_usage_messages",
      );
    }
    if (definition.hasExplicitVersions) {
      expectedTables.push(
        "codex_usage_fast_turns",
        "codex_usage_file_turns",
        "codex_usage_token_snapshots",
        "usage_sync_correction_lineage",
        "usage_sync_daily_aggregates",
        "usage_sync_generation_activations",
        "usage_sync_generation_baselines",
        "usage_sync_generations",
        "usage_sync_latest_outbox",
        "usage_sync_provider_settings_outbox",
        "usage_sync_terminal_conflicts",
        "usage_sync_transfer_day_carryovers",
      );
      const fileTurnColumns = stringRows(
        database,
        `SELECT name FROM pragma_table_info('codex_usage_file_turns')
         ORDER BY cid`,
      );
      const expectedFileTurnColumns =
        definition.codexUsageIndexVersion >= 7 ? ["path", "turn_id", "day"] : ["path", "turn_id"];
      if (JSON.stringify(fileTurnColumns) !== JSON.stringify(expectedFileTurnColumns)) {
        throw new Error(`The Codex file-turn shape is wrong for ${definition.tag}.`);
      }
      const accountDayColumns = stringRows(
        database,
        `SELECT name FROM pragma_table_info('codex_account_usage_days')
         ORDER BY cid`,
      );
      const expectedAccountDayColumns =
        definition.codexUsageIndexVersion >= 8
          ? ["day", "tokens", "observed_at"]
          : ["day", "tokens"];
      if (JSON.stringify(accountDayColumns) !== JSON.stringify(expectedAccountDayColumns)) {
        throw new Error(`The Codex account-day shape is wrong for ${definition.tag}.`);
      }
      const accountMetaColumns = stringRows(
        database,
        `SELECT name FROM pragma_table_info('codex_account_usage_meta')
         ORDER BY cid`,
      );
      const expectedAccountMetaColumns =
        definition.codexUsageIndexVersion >= 8
          ? ["singleton", "refreshed_at"]
          : ["singleton", "observed_at"];
      if (JSON.stringify(accountMetaColumns) !== JSON.stringify(expectedAccountMetaColumns)) {
        throw new Error(`The Codex account-meta shape is wrong for ${definition.tag}.`);
      }
      const activationColumns = stringRows(
        database,
        `SELECT name FROM pragma_table_info('usage_sync_generation_activations')
         ORDER BY cid`,
      );
      const expectedActivationColumns =
        readModelVersion(definition) >= 7
          ? ["active_generation", "ranking_day", "activated_at", "profile_backfill_completed"]
          : ["active_generation", "ranking_day", "activated_at"];
      if (JSON.stringify(activationColumns) !== JSON.stringify(expectedActivationColumns)) {
        throw new Error(`The usage activation shape is wrong for ${definition.tag}.`);
      }
    }
    expectedTables.sort();
    if (JSON.stringify(tables) !== JSON.stringify(expectedTables)) {
      throw new Error(`The table set is wrong for ${definition.tag}.`);
    }
    const views = stringRows(
      database,
      `SELECT name FROM sqlite_schema
       WHERE type = 'view' ORDER BY name`,
    );
    const expectedViews = definition.updateStateVersion === 3 ? ["touchgrassbar_update_state"] : [];
    if (JSON.stringify(views) !== JSON.stringify(expectedViews)) {
      throw new Error(`The view set is wrong for ${definition.tag}.`);
    }
    const triggers = stringRows(
      database,
      `SELECT name FROM sqlite_schema
       WHERE type = 'trigger' ORDER BY name`,
    );
    if (triggers.length !== 0) {
      throw new Error(`The update compatibility view is writable for ${definition.tag}.`);
    }

    const moduleVersions = database
      .query(
        `SELECT module, version FROM touchgrassbar_schema_versions
         ORDER BY module`,
      )
      .all() as { module: string; version: number }[];
    const expectedModuleVersions: { module: string; version: number }[] = [
      { module: "codex-usage-index", version: codexUsageVersion(definition) },
      {
        module: "sanitized-desktop-state",
        version: readModelVersion(definition),
      },
    ];
    if (expectedClaudeVersion !== null) {
      expectedModuleVersions.push({
        module: "claude-usage-index",
        version: expectedClaudeVersion,
      });
    }
    if (definition.hasExplicitVersions) {
      expectedModuleVersions.push(
        { module: "database-coordinator", version: 1 },
        { module: "desktop-lifecycle", version: definition.lifecycleVersion },
        { module: "update-state", version: 3 },
      );
    }
    expectedModuleVersions.sort((left, right) => left.module.localeCompare(right.module));
    if (JSON.stringify(moduleVersions) !== JSON.stringify(expectedModuleVersions)) {
      throw new Error(`The module versions are wrong for ${definition.tag}.`);
    }

    const readModel = database
      .query(
        `SELECT schema_version, contract_version, revision, snapshot_json
         FROM sanitized_desktop_state WHERE singleton = 1`,
      )
      .get() as {
      schema_version: number;
      contract_version: number;
      revision: string;
      snapshot_json: string;
    };
    const persistedSnapshot = JSON.parse(readModel.snapshot_json) as {
      revision: string;
      profile: FixtureManifestEntry["expectedState"]["profile"];
      topModelUsage?: null;
    };
    if (
      readModel.schema_version !== readModelVersion(definition) ||
      readModel.contract_version !== readModelContractVersion(definition) ||
      readModel.revision !== entry.expectedState.revision ||
      persistedSnapshot.revision !== entry.expectedState.revision ||
      JSON.stringify(persistedSnapshot.profile) !== JSON.stringify(entry.expectedState.profile) ||
      Object.hasOwn(persistedSnapshot, "topModelUsage") !== definition.hasTopModelUsage
    ) {
      throw new Error(`The read model state is wrong for ${definition.tag}.`);
    }
    const codexToday = persistedSnapshot as {
      providers?: Array<{
        provider?: string;
        usage?: {
          today?: {
            availability?: string;
            observedTokens?: number;
            apiEquivalentCostUsd?: number;
            apiEquivalentCostBasis?: string;
            apiEquivalentCostQuality?: string;
          };
        };
      }>;
    };
    const codexPresentation = codexToday.providers?.find(
      (provider) => provider.provider === "codex",
    );
    const expectedCodexToday = entry.expectedState.usage.codex.at(-1);
    if (
      !expectedCodexToday ||
      codexPresentation?.usage?.today?.availability !== "current" ||
      codexPresentation.usage.today.observedTokens !== expectedCodexToday.observedTokens ||
      codexPresentation.usage.today.apiEquivalentCostUsd !== expectedCodexToday.costUsd ||
      codexPresentation.usage.today.apiEquivalentCostBasis !== expectedCodexToday.pricingBasis ||
      codexPresentation.usage.today.apiEquivalentCostQuality !== "local-only"
    ) {
      throw new Error(`The visible usage state is wrong for ${definition.tag}.`);
    }
    if (
      JSON.stringify(storedUsageFacts(database, "codex")) !==
        JSON.stringify(entry.expectedState.usage.codex) ||
      (definition.hasClaudeUsageIndex &&
        JSON.stringify(storedUsageFacts(database, "claude")) !==
          JSON.stringify(entry.expectedState.usage.claude)) ||
      (!definition.hasClaudeUsageIndex && entry.expectedState.usage.claude.length !== 0)
    ) {
      throw new Error(`The retained usage state is wrong for ${definition.tag}.`);
    }
    if (definition.codexUsageIndexVersion >= 13) {
      const days = stringRows(
        database,
        `SELECT day FROM codex_usage_account_sources
         JOIN usage_contributions USING(day, key)
         JOIN codex_account_usage_days USING(day, tokens)
         JOIN provider_accounts USING(slot, provider)
         WHERE provider = 'codex' AND account = 1 AND pending = 0 ORDER BY day`,
      );
      if (
        JSON.stringify(days) !==
        JSON.stringify(entry.expectedState.usage.codex.map(({ day }) => day))
      ) {
        throw new Error(`The Codex account sources are wrong for ${definition.tag}.`);
      }
    }
    if (expectedClaudeVersion !== null && expectedClaudeVersion >= 9) {
      const roots = stringRows(database, "SELECT path FROM claude_usage_frame_sources");
      if (
        roots.length !== entry.expectedState.usage.claude.length ||
        roots.some((root) => root !== claudeRootDigest)
      ) {
        throw new Error(`The Claude frame sources are wrong for ${definition.tag}.`);
      }
    }

    const updateColumns = stringRows(
      database,
      "SELECT name FROM pragma_table_info('touchgrassbar_update_state') ORDER BY cid",
    );
    const expectedUpdateColumns =
      definition.updateStateVersion === 1
        ? ["singleton", "last_automatic_check_at", "offered_version", "minimum_required_version"]
        : [
            "singleton",
            "automatic_checks_enabled",
            "last_automatic_check_at",
            "offered_version",
            "minimum_required_version",
          ];
    if (JSON.stringify(updateColumns) !== JSON.stringify(expectedUpdateColumns)) {
      throw new Error(`The update state columns are wrong for ${definition.tag}.`);
    }
    const hasAutomaticChecks = updateColumns.includes("automatic_checks_enabled");
    if (hasAutomaticChecks !== definition.updateStateVersion >= 2) {
      throw new Error(`The update state shape is wrong for ${definition.tag}.`);
    }
    const updateState = database
      .query(
        `SELECT last_automatic_check_at, offered_version, minimum_required_version
         FROM touchgrassbar_update_state WHERE singleton = 1`,
      )
      .get() as {
      last_automatic_check_at: number;
      offered_version: string;
      minimum_required_version: string;
    };
    if (
      updateState.last_automatic_check_at !== entry.expectedState.lastAutomaticCheckAt ||
      updateState.offered_version !== entry.expectedState.offeredVersion ||
      updateState.minimum_required_version !== entry.expectedState.minimumRequiredVersion
    ) {
      throw new Error(`The update state values are wrong for ${definition.tag}.`);
    }
    if (hasAutomaticChecks) {
      const enabled = Number(
        scalarValue(
          database
            .query(
              `SELECT automatic_checks_enabled
               FROM touchgrassbar_update_state WHERE singleton = 1`,
            )
            .get(),
        ),
      );
      if (Boolean(enabled) !== entry.expectedState.automaticChecksEnabledAfterUpgrade) {
        throw new Error(`The update setting is wrong for ${definition.tag}.`);
      }
    } else if (!entry.expectedState.automaticChecksEnabledAfterUpgrade) {
      throw new Error(`The update default is wrong for ${definition.tag}.`);
    }
  } finally {
    database.close();
  }
}

async function assertNoSidecars(databasePath: string): Promise<void> {
  for (const sidecar of [`${databasePath}-wal`, `${databasePath}-shm`]) {
    try {
      await access(sidecar);
    } catch {
      continue;
    }
    throw new Error(`Fixture sidecar must not exist: ${sidecar}`);
  }
}

function assertSanitizedBytes(bytes: Uint8Array, databasePath: string): void {
  const content = Buffer.from(bytes).toString("latin1");
  const forbidden = [
    "/Users/",
    "/home/",
    "C:\\Users\\",
    "BEGIN PRIVATE KEY",
    "Bearer ",
    "access_token",
    "refresh_token",
    "sk-proj-",
  ];
  for (const marker of forbidden) {
    if (content.includes(marker)) {
      throw new Error(`Fixture contains forbidden private data: ${databasePath}`);
    }
  }
}

async function writeFixture(definition: FixtureDefinition): Promise<FixtureManifestEntry> {
  if (definition.releaseStatus !== "candidate") {
    throw new Error("The generator cannot write an official release fixture.");
  }
  if (localTagIsAvailable(definition.tag)) {
    throw new Error("The generator cannot write a tagged release fixture.");
  }
  const fixtureDirectory = join(fixturesRoot, definition.tag);
  const databasePath = join(fixtureDirectory, databaseName);
  await rm(fixtureDirectory, { recursive: true, force: true });
  await mkdir(fixtureDirectory, { recursive: true });

  const database = new Database(databasePath, { create: true, strict: true });
  try {
    database.exec(`
      PRAGMA page_size = 4096;
      PRAGMA auto_vacuum = NONE;
      PRAGMA journal_mode = WAL;
      PRAGMA synchronous = FULL;
      PRAGMA foreign_keys = ON;
      BEGIN IMMEDIATE;
      CREATE TABLE touchgrassbar_schema_versions (
        module TEXT PRIMARY KEY,
        version INTEGER NOT NULL CHECK (version >= 1)
      );
    `);
    createLifecycleSchema(database, definition);
    createReadModelSchema(database, definition);
    if (definition.hasExplicitVersions) {
      createUsageSyncSchema(database, definition);
    }
    createCodexUsageSchema(database, definition);
    if (definition.codexUsageIndexVersion >= 10) {
      database.exec(`CREATE TABLE codex_usage_file_model_hours (
               path TEXT NOT NULL,
               day TEXT NOT NULL,
               hour INTEGER NOT NULL CHECK(hour BETWEEN 0 AND 23),
               model TEXT NOT NULL,
               pricing_input_tokens INTEGER NOT NULL,
               pricing_mode TEXT NOT NULL CHECK(pricing_mode IN ('standard', 'fast')),
               input_tokens INTEGER NOT NULL,
               cached_input_tokens INTEGER NOT NULL,
               cache_write_input_tokens INTEGER NOT NULL,
               output_tokens INTEGER NOT NULL,
               reasoning_output_tokens INTEGER NOT NULL,
               observed_tokens INTEGER NOT NULL,
               complete INTEGER NOT NULL,
               observed_through TEXT NOT NULL,
               PRIMARY KEY (path, day, hour, model, pricing_input_tokens, pricing_mode),
               FOREIGN KEY(path) REFERENCES codex_usage_files(path) ON DELETE CASCADE
             );
        INSERT INTO codex_usage_file_model_hours
        SELECT path,day,23,model,pricing_input_tokens,pricing_mode,input_tokens,cached_input_tokens,cache_write_input_tokens,output_tokens,reasoning_output_tokens,observed_tokens,complete,observed_through
        FROM codex_usage_file_model_days WHERE day=(SELECT MAX(day) FROM codex_usage_file_model_days);
      `);
    }
    if (definition.hasClaudeUsageIndex) {
      createClaudeUsageSchema(database, definition);
    }
    createUpdateStateSchema(database, definition);
    if (definition.hasExplicitVersions) {
      setModuleVersion(database, "desktop-lifecycle", definition.lifecycleVersion);
      setModuleVersion(database, "update-state", 3);
      setModuleVersion(database, "database-coordinator", 1);
      database.exec(`PRAGMA user_version = ${databaseFormatFor(definition)}`);
    }
    database.exec("COMMIT");
    database.exec("PRAGMA wal_checkpoint(TRUNCATE)");
    database.exec("PRAGMA journal_mode = DELETE");
    database.exec("VACUUM");
  } finally {
    database.close();
  }

  await rm(`${databasePath}-wal`, { force: true });
  await rm(`${databasePath}-shm`, { force: true });
  checkDatabase(databasePath);
  await assertNoSidecars(databasePath);
  const bytes = await readFile(databasePath);
  assertSanitizedBytes(bytes, databasePath);
  const sha256 = createHash("sha256").update(bytes).digest("hex");
  return {
    tag: definition.tag,
    database: `${definition.tag}/${databaseName}`,
    sha256,
    sourceCommit: definition.sourceCommit,
    releaseStatus: definition.releaseStatus,
    sourceSchema: {
      databaseFormat: databaseFormatFor(definition),
      lifecycle: definition.lifecycleVersion,
      sanitizedDesktopState: readModelVersion(definition),
      codexUsageIndex: codexUsageVersion(definition),
      claudeUsageIndex: claudeUsageVersion(definition),
      updateState: definition.updateStateVersion,
      databaseCoordinator: definition.hasExplicitVersions ? 1 : null,
    },
    sourceFeatures: {
      providerSettings: definition.lifecycleVersion >= 5,
      automaticUpdateChecks: definition.updateStateVersion >= 2,
      claudeUsageIndex: definition.hasClaudeUsageIndex,
      retainedUsage: true,
      topModelUsage: definition.hasTopModelUsage,
    },
    expectedState: {
      revision: definition.revision,
      profile: {
        status: "ready",
        displayName: profileDisplayName,
        touchGrassId: touchGrassId(definition),
      },
      providerSettingsAfterUpgrade: providerSettingsAfterUpgrade(definition),
      usage: {
        codex: codexUsageFacts(definition),
        claude: claudeUsageFacts(definition),
      },
      automaticChecksEnabledAfterUpgrade: definition.updateStateVersion === 1,
      lastAutomaticCheckAt: updateTimestamp(definition),
      offeredVersion: "0.0.9",
      minimumRequiredVersion: "0.0.3",
    },
  };
}

async function readManifest(): Promise<FixtureManifest> {
  const manifest = JSON.parse(await readFile(manifestPath, "utf8")) as FixtureManifest;
  if (manifest.formatVersion !== 1 || !Array.isArray(manifest.fixtures)) {
    throw new Error("The fixture manifest format is not supported.");
  }
  return manifest;
}

function localTagIsAvailable(tag: string): boolean {
  const reference = `refs/tags/${tag}`;
  const present = spawnSync("git", ["show-ref", "--verify", "--quiet", reference], {
    stdio: "ignore",
  });
  if (present.status === 0) return true;
  if (present.status === 1) return false;
  throw new Error(`The source tag cannot be checked for ${tag}.`);
}

function verifyOfficialSourceTag(entry: FixtureManifestEntry): void {
  if (entry.releaseStatus !== "official" || !localTagIsAvailable(entry.tag)) {
    return;
  }
  const reference = `refs/tags/${entry.tag}`;
  const resolved = spawnSync("git", ["rev-parse", "--verify", `${reference}^{commit}`], {
    encoding: "utf8",
    stdio: ["ignore", "pipe", "ignore"],
  });
  if (resolved.status !== 0 || resolved.stdout.trim() !== entry.sourceCommit) {
    throw new Error(`The source commit does not match tag ${entry.tag}.`);
  }
}

async function validateStoredFixture(
  definition: FixtureDefinition,
  entry: FixtureManifestEntry,
): Promise<void> {
  const databasePath = join(fixturesRoot, entry.database);
  validateFixtureContents(databasePath, definition, entry);
  const bytes = await readFile(databasePath);
  const digest = createHash("sha256").update(bytes).digest("hex");
  if (digest !== entry.sha256) {
    throw new Error(`The fixture hash does not match for ${definition.tag}.`);
  }
  assertSanitizedBytes(bytes, databasePath);
  checkDatabase(databasePath);
  await assertNoSidecars(databasePath);
  verifyOfficialSourceTag(entry);
}

function findSingleCandidateDefinition(): FixtureDefinition {
  const candidates = definitions.filter((definition) => definition.releaseStatus === "candidate");
  const candidate = candidates[0];
  if (candidates.length !== 1 || candidate === undefined) {
    throw new Error("The fixture definitions must have one candidate.");
  }
  return candidate;
}

async function generate(): Promise<void> {
  await mkdir(fixturesRoot, { recursive: true });
  const existing = await readManifest();
  const currentCandidate = findSingleCandidateDefinition();
  const definitionsByTag = new Map(definitions.map((definition) => [definition.tag, definition]));
  const existingByTag = new Map(existing.fixtures.map((entry) => [entry.tag, entry]));
  if (
    definitionsByTag.size !== definitions.length ||
    existingByTag.size !== existing.fixtures.length
  ) {
    throw new Error("The fixture history has a duplicate tag.");
  }
  for (const entry of existing.fixtures) {
    if (
      entry.releaseStatus === "official" &&
      definitionsByTag.get(entry.tag)?.releaseStatus !== "official"
    ) {
      throw new Error(`Official fixture ${entry.tag} cannot be removed.`);
    }
    if (
      entry.releaseStatus === "candidate" &&
      entry.tag !== currentCandidate.tag &&
      definitionsByTag.get(entry.tag)?.releaseStatus !== "official"
    ) {
      throw new Error(`Old candidate ${entry.tag} needs an explicit disposition.`);
    }
  }

  const fixtures: FixtureManifestEntry[] = [];
  for (const definition of definitions) {
    if (definition.releaseStatus === "candidate") continue;
    const stored = existingByTag.get(definition.tag);
    if (stored === undefined) {
      throw new Error(`Official fixture ${definition.tag} cannot be created.`);
    }
    const preserved =
      stored.releaseStatus === "candidate"
        ? {
            ...stored,
            releaseStatus: "official" as const,
            sourceCommit: definition.sourceCommit,
          }
        : stored;
    await validateStoredFixture(definition, preserved);
    fixtures.push(preserved);
  }
  fixtures.push(await writeFixture(currentCandidate));

  const manifest = {
    formatVersion: 1,
    generatedBy: "scripts/generate-database-fixtures.ts",
    fixtures,
  };
  await writeFile(manifestPath, `${JSON.stringify(manifest, null, 2)}\n`);
}

async function validate(): Promise<void> {
  const manifest = await readManifest();
  if (manifest.fixtures.length !== definitions.length) {
    throw new Error("The fixture manifest does not list every release.");
  }
  const manifestTags = new Set(manifest.fixtures.map((entry) => entry.tag));
  if (manifestTags.size !== manifest.fixtures.length) {
    throw new Error("The fixture manifest has a duplicate tag.");
  }
  findSingleCandidateDefinition();
  for (const definition of definitions) {
    const entry = manifest.fixtures.find((candidate) => candidate.tag === definition.tag);
    if (entry === undefined) {
      throw new Error(`The fixture manifest is missing ${definition.tag}.`);
    }
    await validateStoredFixture(definition, entry);
  }
  const allowedRootEntries = new Set([
    "README.md",
    "manifest.json",
    ...definitions.map((definition) => definition.tag),
  ]);
  for (const name of await readdir(fixturesRoot)) {
    if (!allowedRootEntries.has(name)) {
      throw new Error(`Unexpected fixture entry: ${name}`);
    }
  }
}

if (process.argv.includes("--check")) {
  await validate();
  console.log(`Validated ${definitions.length} SQLite release fixtures.`);
} else {
  await generate();
  await validate();
  console.log(`Generated ${definitions.length} SQLite release fixtures.`);
}
