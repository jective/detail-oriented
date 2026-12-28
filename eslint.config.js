import tseslint from "typescript-eslint";

export default tseslint.config(
  {
    ignores: [
      "dist/**",
      "node_modules/**",
      "src-tauri/**",
      "target/**",
      "src/bindings/**",
      "tools/**",
      "native/**",
      "vendor/**",
      "fixtures/**",
      // Documentation, plus the helper scripts that generate figures for it. These sit
      // outside the app tsconfig, so the type-checked rule set cannot run on them at all —
      // a nested `.mjs` there aborted the whole lint run — and they ship nothing. Same
      // reasoning as `tools/**` above.
      "docs/**",
    ],
  },
  ...tseslint.configs.recommendedTypeChecked,
  {
    // Root config files sit outside the app tsconfig, so they get syntax-only linting.
    files: ["*.js", "*.cjs", "*.mjs"],
    ...tseslint.configs.disableTypeChecked,
    languageOptions: { parserOptions: { projectService: false, project: false } },
  },
  {
    files: ["src/**/*.ts", "src/**/*.tsx", "vite.config.ts", "vitest.config.ts"],
    languageOptions: { parserOptions: { projectService: true, tsconfigRootDir: import.meta.dirname } },
    rules: {
      "@typescript-eslint/no-floating-promises": "error",
      // A `default:` arm on a union switch is an intentional "everything else" branch here
      // (format families where only a few members need special handling), so it counts as
      // exhaustive. Switches with no default are still checked member by member.
      "@typescript-eslint/switch-exhaustiveness-check": [
        "error",
        { considerDefaultExhaustiveForUnions: true },
      ],
      "@typescript-eslint/no-unused-vars": [
        "error",
        {
          // `_name` marks a parameter that exists to satisfy a shared signature (the IPC
          // client interface) but is genuinely unused by this implementation.
          argsIgnorePattern: "^_",
          varsIgnorePattern: "^_",
          caughtErrorsIgnorePattern: "^_",
          ignoreRestSiblings: true,
        },
      ],
    },
  },
  {
    // Tauri's `invoke` rejects with the plain structured `DoError` object the Rust side
    // returned — not an `Error` instance. The fake IPC must reject identically or the
    // error-handling paths it exercises would not be the ones the real client hits.
    files: ["src/ipc/**/*.ts", "src/ipc/**/*.tsx", "src/**/*.test.ts", "src/**/*.test.tsx"],
    rules: { "@typescript-eslint/prefer-promise-reject-errors": "off" },
  },
);
