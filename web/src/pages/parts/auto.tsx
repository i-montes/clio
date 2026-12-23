import { useEffect } from "react";
import { useLocation } from "react-router";

import { useT } from "../../i18n";
import { Away } from "./away";
import { PartsPage } from "./common";
import { Round } from "./round";
import { Services, StartsAlone } from "./services";
import { Wakes } from "./wakes";

/** «Por su cuenta»: all that Clio does with nobody asking, one part under another. */
export function AutoPage() {
  const w = useT().piezas.auto;
  const { hash } = useLocation();
  useEffect(() => {
    const part = document.getElementById(hash.slice(1));
    if (!part?.parentElement) return;
    // The parts above it are read after it is reached, and push it down: gone to again as they come.
    const grown = new ResizeObserver(() => {
      part.scrollIntoView();
    });
    grown.observe(part.parentElement);
    const late = setTimeout(() => grown.disconnect(), 2000);
    return () => {
      clearTimeout(late);
      grown.disconnect();
    };
  }, [hash]);
  return (
    <PartsPage title={w.title} subtitle={w.subtitle}>
      <StartsAlone />
      <Away />
      <Round />
      <Wakes />
      <Services />
    </PartsPage>
  );
}
