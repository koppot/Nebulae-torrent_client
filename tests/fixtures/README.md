SYNTHETIC fixtures for the ADC swarm-members peer-name path. No real ADC recording exists in this repo.

- adc-swarm-members-http-response.json: body shape that `request_swarm_members`
  (src-tauri/src/commands/tracker.rs, struct `SwarmMember`) accepts from
  POST https://asiandvdclub.org/api/nebulae/swarm_members. The shape is derived
  from the parser, not from a captured server response. The fourth entry is an
  address that was never requested; `adc_swarm_members` must drop it.
- adc-swarm-members-ipc-result.json: what the `adc_swarm_members` Tauri command
  returns to the WebView for the three requested peers (field names are
  snake_case, matched_at_epoch_ms is stamped by the command).

All usernames, addresses (RFC 5737 / RFC 3849 documentation ranges) and ids are invented.
