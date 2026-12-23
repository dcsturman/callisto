import globals from "globals";
import pluginJs from "@eslint/js";
import tseslint from "typescript-eslint";
import eslintReact from "@eslint-react/eslint-plugin";


/** @type {import('eslint').Linter.Config[]} */
export default [
  // The build output is generated, not written: only the source is linted.
  {ignores: ["build/**"]},
  {files: ["**/*.{js,mjs,cjs,ts,jsx,tsx}"]},
  {languageOptions: { globals: globals.browser }},
  pluginJs.configs.recommended,
  ...tseslint.configs.recommended,
  eslintReact.configs["recommended-typescript"],
  {
    rules: {
      /* Useful checks that the recommended set leaves out */
      "@eslint-react/dom-no-unsafe-target-blank": "error",
      "@eslint-react/no-duplicate-key": "error",
      "@eslint-react/no-missing-component-display-name": "error",
      /* Recommended checks that existing code does not pass yet */
      "@eslint-react/exhaustive-deps": "off",
      "@eslint-react/naming-convention-ref-name": "off",
      "@eslint-react/no-array-index-key": "off",
      "@eslint-react/set-state-in-effect": "off",
      "@eslint-react/use-state": "off",
    },
  }
];
