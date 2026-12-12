// Loaded into Node's CLI by the harnesses (NODE_OPTIONS=--import <this>),
// and with it into its download worker thread: every https fetch goes to
// GMAX_DOWNLOAD_ORIGIN as `<origin>/<host>/<path>`, as gmaxd sends it, so
// both sides download from download-stub.mjs. Node itself has no such
// setting; its URLs (and so its error messages) stay the https ones.
const origin = process.env.GMAX_DOWNLOAD_ORIGIN;
const fetch = globalThis.fetch;
if (origin && fetch) {
  globalThis.fetch = (input, init) => {
    const url = typeof input === "string" ? input : input instanceof URL ? input.href : input.url;
    return fetch(url.startsWith("https://") ? `${origin}/${url.slice("https://".length)}` : input, init);
  };
}
