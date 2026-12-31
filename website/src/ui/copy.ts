// The Copy buttons of ui/Code.astro. They are hidden until this runs: without JavaScript there is nothing to press.
const status = document.createElement("p");
status.className = "sr";
status.setAttribute("role", "status");
document.body.append(status);

document.querySelectorAll<HTMLButtonElement>("[data-copy]").forEach((button) => {
  let back = 0;
  button.hidden = false;
  button.addEventListener("click", async () => {
    const code = button.closest("figure")!.querySelector("pre code")!;
    let said = "Copied";
    try {
      await navigator.clipboard.writeText(code.textContent!);
    } catch {
      getSelection()?.selectAllChildren(code); // without the right to the clipboard, the text is at least selected
      said = "Selected";
    }
    button.textContent = status.textContent = said;
    clearTimeout(back);
    back = window.setTimeout(() => {
      button.textContent = "Copy";
      status.textContent = "";
    }, 2000);
  });
});
