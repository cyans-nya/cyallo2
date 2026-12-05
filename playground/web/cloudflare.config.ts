import { defineConfig } from "cf/config";
export default defineConfig({
  worker: {
    name: "cyallo-playground",
    compatibilityDate: "2026-12-04",
    assets: {
      notFoundHandling: "single-page-application",
    },
    domains: ["playground.cyallo.cyans.me"],
    observability: {
      enabled: true,
      traces: {
        enabled: true,
      },
    },
  },
});
