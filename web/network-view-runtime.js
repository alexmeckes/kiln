// Reuse ordinary bounded asset admission/residency with authenticated view
// delivery. Every renderer adapter receives only the server's render projection.
import { loadRenderAssets, updateMeshStreaming, meshStreamingStatus } from './player-runtime.js';
const adapters = new WeakMap();
function adapter(renderer, view) {
  let entry = adapters.get(renderer);
  if (entry?.view === view) return entry.value;
  const value = {
    missing_assets: () => renderer.missing_network_view_assets(view),
    missing_instance_tables: () => renderer.missing_network_view_instance_tables?.(view) || '[]',
    missing_textures: () => renderer.missing_network_view_textures(view),
    missing_material_programs: () => renderer.missing_network_view_programs(view),
    prepare_scene_render_pipeline: () => renderer.prepare_network_view(view),
    render_asset_ids: () => renderer.network_view_asset_ids(view),
    streaming_mesh_assets: () => renderer.streaming_network_view_meshes(view),
    validate_streaming_meshes: () => renderer.validate_network_view_meshes(view),
    retain_render_assets: (ids) => renderer.retain_render_assets(ids),
    import_glb: (...args) => renderer.import_glb(...args),
    import_instance_table: (...args) => renderer.import_instance_table(...args),
    import_texture: (...args) => renderer.import_texture(...args),
    import_material_program: (...args) => renderer.import_material_program(...args),
  };
  adapters.set(renderer, { view, value });
  return value;
}
function options(renderer, view, host, extra) {
  const first = JSON.parse(view.network_authoritative_frame_json());
  return {
    ...extra,
    loadBytes: async (id) => (await host.loadViewAsset(id)).bytes,
    isCurrent: () => {
      if (adapters.get(renderer)?.view !== view || (extra.isCurrent && !extra.isCurrent()))
        return false;
      try {
        const current = JSON.parse(view.network_authoritative_frame_json());
        return (
          current.generation === first.generation &&
          current.ownership_epoch === first.ownership_epoch &&
          current.world?.epoch === first.world?.epoch
        );
      } catch {
        return false;
      }
    },
  };
}
export async function loadNetworkViewAssets(renderer, view, host, extra = {}) {
  await loadRenderAssets(
    adapter(renderer, view),
    view,
    undefined,
    options(renderer, view, host, extra),
  );
}
export function updateNetworkViewMeshStreaming(renderer, view, host, extra = {}) {
  updateMeshStreaming(
    adapter(renderer, view),
    view,
    undefined,
    options(renderer, view, host, extra),
  );
}
export function networkViewMeshStatus(renderer, view) {
  return meshStreamingStatus(adapter(renderer, view));
}
