# Grackle character references

Generated concept paintings for the [character lineup](../characters.md). Use the silhouettes, gestures and color placement to guide the models. The little grackle is a recurring illustration detail.

| Cowboy | Society lady |
| --- | --- |
| ![Cowboy](cowboy.png) | ![Society lady](society_lady.png) |
| Long chin, brown forelock, tipped brim and a crooked smile. Short indigo denim jacket, red ascot bandana, long khaki trousers and worn leather boots. | Copper hair, tilted blue hat and matching bow. Large puffed sleeves above fitted forearms, a narrow waist and a sweeping chestnut skirt. Keep plaid concentrated at the center. |

The society lady draws on the supplied photographs of Dolly Levi in American Players Theatre’s production of *The Matchmaker*. Keep her chin high and her gloves immaculate. The delicate hand gesture and the way she plants her parasol distinguish her from the cowboy’s casual lean.

## First portrait sculpts

![Cowboy and society lady head meshes from three angles](portrait-meshes.png)

This offline rendering uses the lineup's field functions and extraction grids, with simple directional lighting. The closed smiles are static. Both sets of sockets await eyes and lids. In the lineup, enable **Sculpted heads** and **Sculpted bodies** and turn off **Hats** and **Costumes** to judge the anatomy. Check the cowboy's narrow hips, long lower face and raised mouth corner against the lady's rounder hips, fuller cheeks and short chin.

## Eyes and lids

![Cowboy and society lady with eyes, lids and brows](portrait-eyes.png)

Offline mesh study with directional lighting. Compare the cowboy's side glance and lower upper lids with the lady's lifted gaze and fine arched brows. The earlier empty-socket study above records the previous pass.

## Cowboy subdivision trial

In each offline comparison, the upper row uses the original blended volumes. The lower row uses the authored cage after two Catmull–Clark passes. The hair and eyes are shared. Compare the brow-to-nose profile, the corners of the smile, the underside of the chin and the transition between cheek and ear.

![Clay comparison](cowboy-subdivision-clay.png)

![Color comparison](cowboy-subdivision-color.png)

## Lineup hats

The cowboy wears `cowboy_hat.gpp` at subdivision 2. The society lady wears `society_lady_hat.gpp` over her updo. This offline render uses the posed lineup meshes with simplified lighting. Use **Hats** in the lineup to compare the silhouettes with and without the props.

![Front, three-quarter and profile views of the two hats](lineup-hats.png)

## Illustrated lighting study

The lineup opens in **Illustrated** with sculpted heads. Switch to **Flat** to check the base colors or **Shaded** to compare with ordinary studio lighting. These Bevy captures use sculpted bodies too. The cowboy and society lady stand 6.3 heads tall, measured without hats or hair.

![Cowboy, circus performer, society lady and businessman](illustrated-portraits.png)

The shader places the cheek tint in head space so it follows a turn. The key and warm rim stay relative to the camera. A dark copy behind the cast expands along the projected normals to outline the silhouette. Compare the performer's cheekbones and brow with the cowboy's at portrait distance, then check how much of the lighting remains at lineup distance.

![Six characters in the illustrated lineup](illustrated-lineup.png)

## Society lady and circus performer

The two studies use the cowboy's subdivision topology with separate contours. The lady has a continuous cheek-to-chin curve and raised smile corners. The performer has a stronger brow, a broad chin and a jaw that angles back toward the ears. These Bevy captures use the Illustrated finish at subdivision 2.

![Front, three-quarter and side views of the society lady and circus performer](subdivision-portraits.png)

## Joined necks

The cowboy, society lady and performer have continuous subdivision meshes from the jaw to the base of the neck. Check the throat below the chin in profile and the curve from the ears toward the shoulders in the three-quarter views.

![Front, three-quarter and profile views of the joined necks](joined-necks.png)

## Skin lighting

The upper row uses the first Illustrated shader. The lower row uses the same poses with a separate treatment for skin. The shader spreads red light farther into shadow, softens the rim and adds a broad reflection. The face also has localized warmth at the cheeks, ears, nose and modeled lips. The neck, hands and lids share the skin lighting. Compare the shadow under each jaw and the highlight on the performer's forehead.

![Bevy skin study with the earlier lighting above the revised lighting](skin-lighting.png)

This is an approximation of scattering with the lineup's camera-relative light. It does not trace light through the skin. The captures above predate cast shadows.

## Cast shadows and cheek contours

The top row shows the earlier lighting. The lower row uses a camera-relative directional shadow map in **Illustrated**. Toggle **Hats** while orbiting to isolate the shadow from each brim. The outlines do not cast. The cheek controls now follow a smoother slope from the smile to the cheekbone, with less of a ridge where the closely spaced nose rows cross the cheek.

![Earlier portraits above the revised shadows and cheek contours](cast-shadows.png)

## Cowboy outfit

The short jacket leaves the belt visible. The red scarf frames the chin and the cuffs and shirt separate the denim from the hands and trousers. The boot shafts taper toward the ankles. From left to right the Bevy captures show the underlying sculpt, front, three-quarter, back, run and silhouette.

![Cowboy clothing and silhouette study](cowboy-outfit.png)

## Society lady outfit

The two supplied photographs of Dolly Levi in American Players Theatre’s *The Matchmaker* show the [full dress and parasol](matchmaker-full.png) and the [sleeve gathers and bow on stage](matchmaker-stage.png). Keep the blue bow close to the chin and the plaid narrow on the skirt. The fitted forearms and ivory gloves should stand clear of the sleeves.

![Society lady in the lineup](lady-outfit.png)

## Circus strongman

The strongman wears a red and ivory striped singlet, a dark belt with a brass buckle, wrist cuffs and boots. His bare chest and limbs use the same skin material as his face. The handlebar mustache follows the head scale. Toggle **Costumes** to compare the silhouette and the facial hair.

![Strongman costume study](strongman-outfit.png)

The revised lineup strongman transfers 22% of his leg length to his torso and lifts the leading thigh further during the airborne cycle. The belt now follows the lower torso. Compare the original front view on the left with the revised front, three-quarter, profile, run and airborne poses.

![Strongman proportions and motion](strongman-proportions.png)

## Cowboy trouser skinning

The trousers share vertices across the seat and crotch. Check the belt, knees and boot openings in the front and rear standing views, run, airborne pedal and crouch.

![Cowboy trouser deformation](cowboy-skinning.png)

## Continuous skinning

![Cowboy jacket, trousers and strongman in six poses](continuous-skinning.png)

Check the shoulder curve with the arms down and raised, then follow the stripes across the waist and the thighs into the crouch. The captures show front, rear three-quarter, profile, run, airborne and crouch in Illustrated mode.

## Dress layers

![Society lady in motion, with the outer layers removed in turn and a view through the open hem](dress-layers.png)

The first row shows the front, rear, crouch and run. The second shows the airborne pose, the petticoat, the gathered drawers and the view from below. With the lady visible in the lineup, leave **Costumes** on and toggle **Skirt** and **Petticoat** independently. The chestnut skirt and ivory petticoat each have an inner lining and turned hem. The shorter petticoat ends in a scalloped band. The drawers gather below the knees over dark stockings and heeled shoes.

### Falling and running

![Airborne folds above, running clearance below](dress-motion.png)

The lineup uses **Airborne** for the entire pedal cycle. The hem draws inward and upward into folds below the knees. Both layers follow the feet, and the tilted waist follows the pelvis. The lower row shows four points in the running stride. Look for the heel and toe emerging below the hem without breaking through the back of the skirt.

### Puffed sleeves

![The lady’s bodice and sleeves in standing, running, airborne and crouching poses](puffed-sleeves.png)

The bodice, puffed sleeves and fitted forearms share one mesh. The dark bands bend with the elbows. The two widest rows of each sleeve move with the upper arm to preserve the gathers.
