// Entry point for a standalone React build. Each plate has its own theme scope.
import { createRoot } from "react-dom/client";
import "../kit/iso.css";
import { TestRigFigure } from "./test-rig/figure";
import { SpotPlateFigure } from "./spot-plate/figure";

const root = document.getElementById("gallery");
if (!root) throw new Error("Missing gallery element");

createRoot(root).render(
  <main style={{maxWidth: 860, margin: "auto", padding: 16}}>
    <section className="iso" data-theme="light" id="rig">
      <TestRigFigure />
    </section>
    <section className="iso" data-theme="dark" id="plate">
      <SpotPlateFigure />
    </section>
  </main>
);
