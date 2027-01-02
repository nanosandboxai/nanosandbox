// Typed wrappers for the identities of an add-on's place (commands/addon.rs, addon_identities.rs).
import { call } from "./client";
import type { PlaceIdentity } from "./bindings/PlaceIdentity";

export function placeIdentities(place: string): Promise<PlaceIdentity[]> {
  return call<PlaceIdentity[]>("place_identities", { place });
}

/** End its access; it is turned on again on the place's page. */
export function placeIdentityOff(place: string, id: string): Promise<void> {
  return call<void>("place_identity_off", { place, id });
}

/** Open the place's page where they are made and changed. */
export function placeIdentityPage(place: string): Promise<void> {
  return call<void>("place_identity_page", { place });
}
