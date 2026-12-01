// History adapter: owns window.history and popstate, exposes the current route.

import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { NavigationPort } from "../application/ports.ts";
import { parseRoute, type Route } from "../domain/routes.ts";

export const NAVIGATE_EVENT = "navigate";

export interface NavigateEventDetail {
  path: string;
  replace: boolean;
}

function dispatchNavigate(path: string, replace: boolean): void {
  window.dispatchEvent(
    new CustomEvent<NavigateEventDetail>(NAVIGATE_EVENT, {
      detail: { path, replace },
    }),
  );
}

export function useHistoryRouter(): NavigationPort {
  const [route, setRoute] = useState<Route>(() => parseRoute(window.location.pathname));
  // navigate() is often called from an async continuation that resumes before
  // React commits the setRoute() update, so the latest route is mirrored here
  // synchronously and the port reads it at call time instead of at render time.
  const routeRef = useRef<Route>(route);
  const commit = useCallback((next: Route): void => {
    routeRef.current = next;
    setRoute(next);
  }, []);

  useEffect(() => {
    const onPopState = (): void => {
      const path = window.location.pathname;
      commit(parseRoute(path));
      dispatchNavigate(path, false);
    };
    window.addEventListener("popstate", onPopState);
    return () => {
      window.removeEventListener("popstate", onPopState);
    };
  }, [commit]);

  const navigate = useCallback(
    (path: string, options?: { replace?: boolean }): void => {
      const replace = options?.replace === true;
      if (replace) {
        window.history.replaceState(null, "", path);
      } else {
        window.history.pushState(null, "", path);
      }
      commit(parseRoute(path));
      dispatchNavigate(path, replace);
    },
    [commit],
  );

  return useMemo<NavigationPort>(
    () => ({
      // A getter so ports captured in earlier renders still report the route
      // that navigate()/popstate has already applied, not their stale render.
      get route(): Route {
        return routeRef.current;
      },
      navigate,
    }),
    // The port object is recreated when route changes so consumers that read
    // `port.route` during render observe the committed route.
    [route, navigate],
  );
}
