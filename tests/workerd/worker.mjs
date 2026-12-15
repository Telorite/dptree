import wasm from "./probe.wasm";

export default {
  async test() {
    const { exports: { route } } = await WebAssembly.instantiate(wasm);
    const cases = [
      [0, 7, "filter miss preserves the outer binding"],
      [1, 22, "taken branch projects and resumes its local future"],
      [2, 7, "declined projection restores the outer binding"],
      [1, 22, "next dispatch has independent bindings"],
    ];
    for (const [input, expected, why] of cases) {
      const actual = route(input);
      if (actual !== expected) {
        throw new Error(`${why}: expected ${expected}, got ${actual}`);
      }
    }
  },
};
