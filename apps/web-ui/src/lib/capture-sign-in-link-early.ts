import { captureSignInLink } from './sign-in-link';

// This module is intentionally tiny and side-effect-only: main.tsx imports it before fonts,
// React, the router, and every other application module so a one-time code never reaches
// module-evaluated URL consumers or browser history.
captureSignInLink();
