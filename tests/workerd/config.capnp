using Workerd = import "/workerd/workerd.capnp";

const config :Workerd.Config = (
  services = [(
    name = "dptree-dispatch",
    worker = (
      compatibilityDate = "2026-09-02",
      modules = [
        (name = "worker", esModule = embed "worker.mjs"),
        (name = "./probe.wasm", wasm = embed "probe.wasm"),
      ],
    ),
  )],
);
