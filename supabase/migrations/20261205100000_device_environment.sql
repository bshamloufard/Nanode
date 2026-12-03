-- A device's APNs environment is one of the two client-protocol.md names
-- (`PUT /v1/devices/{device_id}`); the push sender picks the host by it.
alter table public.devices
  add constraint devices_environment_check
  check (environment is null or environment in ('sandbox', 'production'));
