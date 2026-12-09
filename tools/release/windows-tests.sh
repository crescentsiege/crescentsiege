#!/usr/bin/env bash
# Usage: tools/release/windows-tests.sh [CARGO_TEST_ARGS...]
#
# The test run of the release workflow's windows-tests job (.github/workflows/release.yml). Without arguments, it
# runs the workspace's tests with default features, as `cargo test --workspace` does, except the tests that need a
# GPU. With arguments, it runs `cargo test CARGO_TEST_ARGS` with the same skip list instead, to check part of the
# selection (for example `-p cs-engine --lib`).
#
# No GPU tests run here. On a Windows runner, wgpu's DX12 backend offers the WARP software adapter, so a GPU test
# would run on it rather than fail or skip.
#   - cs-render and cs-viewer are left out whole: their tests render by design.
#   - cs-client's tests/smoke_session.rs builds only with the dev and dev-plaintext features, so the default build
#     compiles none of it. The script stops if that gate changes.
#   - Everything else follows one rule: a test that needs a GPU goes in SKIP. That is a test that opens
#     cs_render::GpuDevice::headless(), directly or through a helper or a type built on a device (TextureCache,
#     MeshCache, Assets, OffscreenTarget, a scene). Each entry is the test's full path as the test harness prints
#     it. The run uses --exact, so an entry skips that one test and nothing else, and a full run stops before
#     testing when an entry names no test, so a renamed GPU test can't slip back in.
#
# To find GPU tests, run the tests on Linux with WGPU_BACKEND=gl: cs-render then finds none of its allowed backends,
# so every test that opens a device fails with `Backend`.
set -euo pipefail

SKIP=(
  # cs-engine library: assets::meshes::tests
  assets::meshes::tests::eng_040_managed_meshes_and_textures_load_on_the_pool_and_the_caches_start_no_threads
  assets::meshes::tests::eng_050_060_a_mesh_request_is_a_mesh_entry_charged_to_the_mesh_budget
  assets::meshes::tests::eng_051_a_mesh_entry_is_loading_while_its_task_runs
  assets::meshes::tests::eng_053_a_mesh_without_an_entry_or_textures_requests_none
  assets::meshes::tests::eng_062_an_unused_mesh_is_released_after_its_keep_time_and_its_gpu_buffers_freed
  assets::meshes::tests::eng_064_a_mesh_in_use_is_not_evicted
  assets::meshes::tests::eng_064_an_unused_mesh_over_budget_is_evicted_and_its_gpu_buffers_freed
  assets::meshes::tests::eng_065_a_mesh_refused_with_limit_never_loads_and_its_handles_fail
  assets::meshes::tests::eng_067_a_mesh_entry_has_the_class_its_request_site_set
  assets::meshes::tests::eng_075_076_an_unused_mesh_is_released_at_once_and_its_gpu_buffers_freed
  assets::meshes::tests::q_1657_a_mesh_entry_is_charged_its_gpu_buffers_and_the_cpu_data_it_keeps
  assets::meshes::tests::q_1657_a_mesh_over_the_configured_largest_asset_fails_with_limit
  assets::meshes::tests::q_1657_a_ready_mesh_entry_holds_its_material_textures_for_its_lifetime
  # cs-engine library: assets::textures::tests
  assets::textures::tests::eng_040_a_managed_texture_loads_on_the_pool_and_the_cache_starts_no_threads
  assets::textures::tests::eng_050_060_a_texture_request_is_a_texture_entry_charged_its_gpu_bytes
  assets::textures::tests::eng_051_a_texture_entry_is_loading_while_its_task_runs
  assets::textures::tests::eng_051_held_texture_work_refused_when_raised_fails_as_a_held_load_does
  assets::textures::tests::eng_053_a_sequence_naming_itself_as_a_frame_fails_with_dependency_and_is_released
  assets::textures::tests::eng_062_an_unused_texture_is_released_after_its_keep_time_and_its_gpu_texture_freed
  assets::textures::tests::eng_064_a_texture_in_use_is_not_evicted
  assets::textures::tests::eng_064_an_unused_texture_over_budget_is_evicted_and_its_gpu_texture_freed
  assets::textures::tests::eng_065_a_quality_change_over_budget_is_held_until_an_f3_under_budget
  assets::textures::tests::eng_065_a_sequence_descriptor_over_budget_is_held_until_an_f3_under_budget
  assets::textures::tests::eng_065_a_texture_load_is_held_over_budget_until_a_more_urgent_request_raises_it
  assets::textures::tests::eng_065_a_texture_refused_with_limit_never_loads_and_its_handles_fail
  assets::textures::tests::eng_066_a_quality_change_charges_the_new_version_once_it_is_uploaded
  assets::textures::tests::eng_067_a_held_texture_is_raised_by_a_more_urgent_hold
  assets::textures::tests::eng_067_a_texture_entry_has_the_class_its_request_site_set
  assets::textures::tests::eng_075_076_an_unused_texture_is_released_at_once_and_its_gpu_texture_freed
  assets::textures::tests::q_1648_a_sequences_held_frames_are_raised_with_the_sequence
  assets::textures::tests::q_1652_a_held_quality_change_is_released_by_a_later_high_request
  assets::textures::tests::q_1652_a_held_sequence_is_released_by_a_later_high_request_and_its_frames_follow
  assets::textures::tests::q_1657_a_texture_over_the_configured_largest_asset_fails_with_limit
  assets::textures::tests::tex_014_a_managed_texture_shows_a_placeholder_while_it_loads
  # cs-engine library: front_scene::tests
  front_scene::tests::eng_012_the_select_scene_advances_once_per_frame_in_its_update_and_its_draw_only_draws
  front_scene::tests::eng_056_a_wrong_kind_effect_plug_fails_on_the_pool_as_on_the_frame_thread
  front_scene::tests::eng_067_a_hosted_scene_attaches_a_weapon_glow_once_its_assets_are_ready
  front_scene::tests::eng_067_a_hosted_scene_attaches_an_effect_plug_once_its_assets_are_ready
  front_scene::tests::eng_067_a_plug_effect_starts_once_its_meshes_are_resident
  front_scene::tests::t_aud_063_select_camera_runs_sound_areas_on_the_host_mixer
  front_scene::tests::t_gst_088_only_in_view_slot_characters_cast_shadows
  front_scene::tests::t_gst_09_select_scene_uses_both_authored_ambient_lights
  front_scene::tests::t_gst_120_create_preview_with_weapon_glow_loads_its_effects
  front_scene::tests::zon_094_select_scene_loads_the_zone_row_without_its_preloads
  # cs-engine library: scene::entities::tests
  scene::entities::tests::ani_050_a_cloak_simulates_once_per_frame_in_the_update_not_in_the_draw
  scene::entities::tests::ani_050_an_effect_attached_to_a_moving_character_sits_at_this_frames_pose
  scene::entities::tests::ani_050_the_cloak_update_uses_row_0_while_the_draw_uses_the_crowding_row
  scene::entities::tests::chr_051_gst_091_own_and_slot_lod_rules_pick_the_drawn_lod
  scene::entities::tests::eng_012_a_counter_characters_attached_effect_advances_once_per_frame
  scene::entities::tests::eng_040_entity_outfits_load_on_the_host_pool_without_entity_outfit_threads
  scene::entities::tests::eng_100_cloak_simulation_draws_from_the_cloak_stream
  scene::entities::tests::eng_100_event_choices_draw_from_the_client_generator
  scene::entities::tests::ent_022_a_stale_outfit_load_result_is_dropped
  scene::entities::tests::itm_087_a_redress_keeps_the_pulse_clock_across_skeleton_and_clip_changes
  scene::entities::tests::itm_087_the_pulse_clock_runs_while_the_entity_is_culled
  scene::entities::tests::q_1657_a_characters_parts_are_part_entries_charged_to_the_mesh_budget
  scene::entities::tests::t_ent_08_left_behind_body_and_replacement_spawn_draw_together
  scene::entities::tests::t_ent_13_bundle_uses_corpse_offset_and_fades_with_its_corpse
  scene::entities::tests::t_ent_17_world_shadow_obeys_the_setting
  # cs-engine library: scene::world::effects::tests
  scene::world::effects::tests::f05_t_fxr_05_beam_renders_its_width_and_height_at_both_times
  scene::world::effects::tests::f11_t_wrn_11_visible_placement_keeps_effect_when_its_mesh_lod_is_suppressed
  scene::world::effects::tests::t_wrn_11_blended_effect_draws_after_opaque_shapes_at_its_offset
  # cs-engine library: scene::world::tests
  scene::world::tests::eng_012_the_draw_advances_no_birds
  scene::world::tests::eng_012_the_draw_draws_no_environment_random_numbers
  scene::world::tests::eng_012_the_draw_updates_no_areas
  scene::world::tests::eng_012_the_draw_updates_no_light_slots
  scene::world::tests::eng_041_a_first_used_effect_bundle_is_read_on_the_pool
  scene::world::tests::eng_041_starting_an_effect_again_reads_the_effect_library_once
  scene::world::tests::eng_048_a_loading_frame_uploads_within_its_own_budget_and_always_its_first_job
  scene::world::tests::eng_056_zone_entry_with_meshes_that_cannot_load_draws_nothing_for_them
  scene::world::tests::eng_056_zone_entry_with_textures_that_cannot_load_draws_their_stand_ins
  scene::world::tests::eng_067_a_waiting_effect_that_is_stopped_never_starts
  scene::world::tests::eng_067_an_effect_first_used_in_play_starts_on_the_frame_its_mesh_is_resident
  scene::world::tests::eng_067_preload_rows_are_loaded_by_the_end_of_the_zone_entry_loading_screen
  scene::world::tests::eng_067_textures_not_ready_do_not_delay_the_start
  scene::world::tests::eng_071_an_effect_first_used_in_play_does_not_wait_for_its_queued_assets
  scene::world::tests::eng_100_shape_sway_draws_from_the_sway_stream
  scene::world::tests::eng_121_pending_upload_bytes_are_the_sum_across_the_caches
  scene::world::tests::eng_121_the_frames_upload_total_counts_both_caches_and_the_meshes
  scene::world::tests::fxr_004_effect_serials_never_repeat_across_runtimes_and_zones
  scene::world::tests::ren_003_one_frame_with_a_quality_reload_and_streamed_loads_uploads_at_most_the_budget
  scene::world::tests::t_eng_03_the_world_scene_draws_from_the_presentation_seed
  scene::world::tests::t_set_06_view_distance_change_sets_the_far_plane_of_the_next_frame
  # cs-client, tests/front_handover.rs: a TextureCache or MeshCache on GpuDevice::headless().
  eng_077_a_failed_zone_texture_does_not_hold_the_loading_screen
  eng_077_zone_ready_waits_for_a_queued_zone_mesh_but_not_a_failed_one
  eng_077_zone_ready_waits_for_a_queued_zone_texture
  t_eng_11_loads_slowed_to_1_s_per_asset_keep_the_loading_screen_drawn
)

EXCLUDED=(cs-render cs-viewer)

cd "$(dirname "$0")/../.."

smoke=crates/cs-client/tests/smoke_session.rs
gate='#![cfg(all(feature = "dev", feature = "dev-plaintext"))]'
if ! grep -qxF "$gate" < <(tr -d '\r' < "$smoke"); then
  echo "windows-tests.sh: $smoke no longer has the crate-level gate $gate; skip its GPU tests by name" >&2
  exit 1
fi

if (($#)); then
  selection=("$@")
  check_skips=false
else
  selection=(--workspace)
  for package in "${EXCLUDED[@]}"; do
    selection+=(--exclude "$package")
  done
  check_skips=true
fi

if $check_skips; then
  # Builds every test target, then lists the tests without running them.
  listed=$(cargo test "${selection[@]}" --locked -- --list)
  listed=${listed//$'\r'/}
  missing=()
  for test in "${SKIP[@]}"; do
    grep -qxF "$test: test" <<<"$listed" || missing+=("$test")
  done
  if ((${#missing[@]})); then
    printf 'windows-tests.sh: these SKIP entries name no test; update the list:\n' >&2
    printf '  %s\n' "${missing[@]}" >&2
    exit 1
  fi
fi

skips=()
for test in "${SKIP[@]}"; do
  skips+=(--skip "$test")
done
cargo test "${selection[@]}" --locked --no-fail-fast -- --exact "${skips[@]}"
