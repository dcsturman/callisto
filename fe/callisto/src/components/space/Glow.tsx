import { useEffect, useMemo } from "react";
import { useThree } from "@react-three/fiber";
import { BlendFunction, BloomEffect, EffectPass } from "postprocessing";
import { NormalBlending } from "three";

/**
 * The glow around the ships and explosions, for use inside an
 * EffectComposer.
 *
 * The finished picture is laid over the page by its own transparency. Empty
 * space is transparent, so the glow shows on planets, ships and explosions and
 * stays off the dark between them, and thin lines come out dim. The library's
 * own Bloom component draws the picture opaque, which puts a haze around the
 * ships and doubles the brightness of the axis lines.
 *
 * It has to be the last effect in the composer. Before another one, it would
 * be laid over whatever was left in the composer's working picture.
 */
export function Glow() {
  const camera = useThree((state) => state.camera);

  const pass = useMemo(() => {
    const bloom = new BloomEffect({
      blendFunction: BlendFunction.ADD,
      // High enough that lit planet surfaces stay out of the glow, while the
      // ships -- HDR well above 1.0 -- are still in it. Tuned against
      // jupiter.json, where a planet filling the view is the worst case for an
      // area-driven effect.
      luminanceThreshold: 0.9,
      luminanceSmoothing: 0.05,
      intensity: 4.0,
    });
    const effects = new EffectPass(camera, bloom);
    effects.fullscreenMaterial.transparent = true;
    effects.fullscreenMaterial.blending = NormalBlending;
    return effects;
  }, [camera]);

  useEffect(() => () => pass.dispose(), [pass]);

  return <primitive object={pass} />;
}
