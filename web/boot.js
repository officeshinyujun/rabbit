// Loads the wasm client and keeps it above the phone's keyboard.
import init from "/rabbit.js";

const status = document.getElementById("status");
const failed = (why) => {
  status.textContent = `rabbit을 열지 못했어요. 새로고침해 주세요. (${why})`;
};
// Called by the app: "" once it runs, else why it does not.
window.rabbitStarted = (error) => (error ? failed(error) : (status.textContent = ""));
init({ module_or_path: "/rabbit_bg.wasm" }).catch(failed);

// iOS Safari lays the keyboard over the page: shrink the app to what is left.
const root = document.getElementById("root");
const view = window.visualViewport;
if (view) {
  const fit = () => {
    const covered = view.scale < 1.01 && window.innerHeight - view.height > 120;
    root.style.top = covered ? `${view.offsetTop}px` : "";
    root.style.height = covered ? `${view.height}px` : "";
    root.style.bottom = covered ? "auto" : "";
  };
  view.addEventListener("resize", fit);
  view.addEventListener("scroll", fit);
}
