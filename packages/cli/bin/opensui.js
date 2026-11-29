#!/usr/bin/env node
import { main } from "../lib/launcher.mjs";

main()
  .then((exitCode) => {
    process.exitCode = exitCode;
  })
  .catch((error) => {
    const message = error instanceof Error ? error.message : String(error);
    console.error(`opensui: ${message}`);
    process.exitCode = 1;
  });
