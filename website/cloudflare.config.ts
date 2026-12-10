export default {
  worker: {
    name: "xpo-docs",
    compatibilityDate: "2026-12-04",
    domains: ["xpo.dynd.ai"],
    workersDev: false,
    previewUrls: true,
    assets: {
      htmlHandling: "auto-trailing-slash",
      notFoundHandling: "404-page",
    },
  },
};
