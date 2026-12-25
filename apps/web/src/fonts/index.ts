// Allo, Silicon UI's typeface: AlloVariableFriendly 1.2.5 cut to Latin, weights 400–700 (115 KB,
// was 385). Silicon UI reads `--font-allo`; one file serves the public site and the station.
import localFont from "next/font/local";

export const allo = localFont({ src: "./allo.woff2", variable: "--font-allo", weight: "400 700", display: "swap" });
