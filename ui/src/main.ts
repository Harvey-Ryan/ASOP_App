// Main window entry. The shell and views live in ./app (ui section); this
// file only loads the theme tokens and starts them.
// No framework, no innerHTML: the DOM is built with createElement only.
import "./theme/themes.css";
import "./app/app.css";
import { startApp } from "./app/shell";

const root = document.getElementById("app");
if (root) startApp(root);
