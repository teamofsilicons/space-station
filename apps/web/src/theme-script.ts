// Runs in <head>, before React: the same choice theme.ts makes, so the first paint is already right.
// It also follows the system while no choice is stored.
export const THEME_KEY = "ss-theme";
export const THEME_SCRIPT = `(function(){var m=matchMedia("(prefers-color-scheme: dark)"),d=document.documentElement;function a(){try{var t=localStorage.getItem("${THEME_KEY}")}catch(e){}d.dataset.theme=t==="light"||t==="dark"?t:m.matches?"dark":"light"}a();m.addEventListener("change",a)})()`;
