// Typed wrappers for the library of an add-on's place (commands/addon.rs, addon_library.rs).
import { call } from "./client";
import type { PlaceAnswer } from "./bindings/PlaceAnswer";
import type { PlaceAsked } from "./bindings/PlaceAsked";
import type { PlaceChange } from "./bindings/PlaceChange";
import type { PlaceEntry } from "./bindings/PlaceEntry";
import type { PlaceEntrySheet } from "./bindings/PlaceEntrySheet";
import type { PlaceLibrary } from "./bindings/PlaceLibrary";

/** The entries of one kind in a place. */
export function placeLibrary(of: PlaceLibrary): Promise<PlaceEntry[]> {
  return call<PlaceEntry[]>("place_library", { of });
}

/** One of them, whole; a secret without its value. */
export function placeLibraryEntry(of: PlaceLibrary, id: string): Promise<PlaceEntrySheet> {
  return call<PlaceEntrySheet>("place_library_entry", { of, id });
}

/** Prepare changes and open the place's page where the person confirms them. Nothing is saved yet. */
export function placeLibrarySave(of: PlaceLibrary, changes: PlaceChange[]): Promise<PlaceAsked> {
  return call<PlaceAsked>("place_library_save", { of, changes });
}

/** What became of them. */
export function placeLibraryAsked(of: PlaceLibrary, asked: string): Promise<PlaceAnswer> {
  return call<PlaceAnswer>("place_library_asked", { of, asked });
}

/** Open their page once more. */
export function placeLibraryAgain(of: PlaceLibrary, asked: string): Promise<void> {
  return call<void>("place_library_again", { of, asked });
}

/** Take them back. */
export function placeLibraryCancel(of: PlaceLibrary, asked: string): Promise<void> {
  return call<void>("place_library_cancel", { of, asked });
}

/** Open the place's page where the person signs in to an MCP server. */
export function placeLibrarySignIn(of: PlaceLibrary, id: string): Promise<void> {
  return call<void>("place_library_sign_in", { of, id });
}

/** End the sign-in to an MCP server. */
export function placeLibrarySignOut(of: PlaceLibrary, id: string): Promise<void> {
  return call<void>("place_library_sign_out", { of, id });
}

/** Delete an entry that the person saw as `revision`; "Changed" when it isn't that any more. */
export function placeLibraryDelete(of: PlaceLibrary, id: string, revision: string): Promise<void> {
  return call<void>("place_library_delete", { of, id, revision });
}
