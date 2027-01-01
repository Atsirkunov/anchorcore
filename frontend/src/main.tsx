import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import "./theme.css";
import App from "./App";
import { AuthGate } from "./AuthGate";
import { ErrorBoundary } from "./ErrorBoundary";
import { ProjectsProvider } from "./ProjectsContext";
import { StartupGate } from "./StartupGate";
import { TeamLicenseGate } from "./TeamLicenseGate";

const queryClient = new QueryClient({
  defaultOptions: { queries: { staleTime: 0, retry: 1, refetchOnWindowFocus: false } },
});
// R50.3: signing out (or a 401) forgets everything fetched under that session.
const clearCache = () => queryClient.clear();

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    {/* R41.7: nothing below may call the API before the database is ready. */}
    <StartupGate>
      {/* R50.3: with Team auth on, nothing below runs until someone signs in. */}
      <AuthGate onSignedOut={clearCache}>
        {/* Team edition only: lets admins paste/drop a license before loading the workspace; Personal passes straight through. */}
        <TeamLicenseGate>
          <QueryClientProvider client={queryClient}>
            <ProjectsProvider>
              <ErrorBoundary label="app">
                <App />
              </ErrorBoundary>
            </ProjectsProvider>
          </QueryClientProvider>
        </TeamLicenseGate>
      </AuthGate>
    </StartupGate>
  </StrictMode>,
);
