// What Builder's edit to the recipe means, as the shell will report it after
// diffing the recipe before and after the patch. Data from `pipmod mod`.

export const proposalVisuals = {
  adds: [
    {
      after: "Interior Lighting Overhaul",
      mod: {
        name: "Nevada Skies",
        category: "Weather",
        target: "data",
        enabled: true,
        nexus: 35998,
        nexusName: "Nevada Skies - Weather Effects",
        author: "Yossarian and Anro24",
        version: "vFinal-Rework",
        why: "Weather and sky variety that keeps the vanilla mood; settings in MCM.",
        files: [{ name: "Nevada Skies 2281 Rework", version: "vFinal-Rework", size: 125_096_755 }],
        plugins: [],
        fomod: {},
        status: "new",
      },
    },
    {
      after: "Nevada Skies",
      mod: {
        name: "NMC's Texture Pack",
        category: "Textures",
        target: "data",
        enabled: true,
        nexus: 43135,
        nexusName: "NMCs_Texture_Pack_For_New_Vegas",
        author: "NeilMc_NMC",
        version: "1.0",
        why: "Sharper roads, rocks and buildings. The small pack is the lightest of the three sizes.",
        files: [
          { name: "NMCs Textures NV SMALL Pack SINGLE FILE FOR NMM", version: "1.0", size: 899_782_042 },
          { name: "NMC New Vegas Patch for ALL Sized packs", version: "1.1", size: 32_715_571 },
        ],
        plugins: [],
        fomod: {},
        status: "new",
      },
    },
  ],
  removes: [],
  changes: [],
};
