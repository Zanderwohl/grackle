const status = document.querySelector("#status");
const savedInvite = sessionStorage.getItem("grackle-invite");
sessionStorage.removeItem("grackle-invite");
if (!location.hash && savedInvite && /^[a-f0-9]{32}$/.test(savedInvite)) {
  history.replaceState(null, "", "#invite=" + savedInvite);
}
const canvas = document.querySelector("#game");
canvas.addEventListener("click", async () => {
  if (canvas.hasAttribute("data-aim") && !document.pointerLockElement) {
    try {
      await canvas.requestPointerLock();
    } catch {
      // Escape or a tab switch can cancel the request. The click prompt remains available.
    }
  }
});
document.addEventListener("pointerlockchange", () => {
  canvas.toggleAttribute("data-locked", document.pointerLockElement === canvas);
});
const stage = document.querySelector("#stage");
const progress = document.querySelector("#load-progress");
const size = document.querySelector("#size");
const mib = bytes => (bytes / (1024 * 1024)).toFixed(1);

async function loadModule() {
  stage.textContent = "Downloading and unpacking Grackle…";
  const response = await fetch(new URL("./grackle_bg.wasm", import.meta.url));
  if (!response.ok) throw new Error("Game download returned HTTP " + response.status);
  const total = Number(response.headers.get("X-Wasm-Bytes"));
  let received = 0;
  if (total > 0) {
    progress.max = total;
    progress.value = 0;
  }
  const body = response.body.pipeThrough(new TransformStream({
    transform(chunk, controller) {
      received += chunk.byteLength;
      if (total > 0) progress.value = received;
      size.textContent = total > 0
        ? mib(received) + " / " + mib(total) + " MiB"
        : mib(received) + " MiB";
      controller.enqueue(chunk);
    },
    flush() {
      stage.textContent = "Compiling the game…";
      progress.removeAttribute("value");
    }
  }));
  return WebAssembly.compileStreaming(new Response(body, { headers: { "Content-Type": "application/wasm" } }));
}

try {
  if (!navigator.gpu) throw new Error("This game requires a browser with WebGPU enabled.");
  const { default: start } = await import("./grackle.js");
  const module = await loadModule();
  stage.textContent = "Starting Grackle…";
  await start({ module_or_path: module });
  status.hidden = true;
  canvas.focus();
} catch (error) {
  document.querySelector("#retry").hidden = false;
  progress.hidden = true;
  size.textContent = "";
  stage.textContent = "Could not start Grackle. " + error.message;
}
