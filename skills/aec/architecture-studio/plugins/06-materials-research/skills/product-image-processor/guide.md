# Product image processing

Read the [project CSV](../../schema/sheet-conventions.md). Map the product name and image URL in columns C and AC to approved local images by row. Preserve the original, record missing inputs and reject paths outside the project. Remote collection is a separate permission.

Use the member image-processing workflow or a local Pillow installation. Work in a fresh directory and separate originals, optimised files and cutouts. Decode one file at a time, check the actual format and dimensions, apply EXIF orientation, convert to sRGB and thumbnail to a maximum edge of 2,000 pixels without upscaling. Export PNGs named by stable row number. Preserve alpha and omit location metadata.

If cutouts are requested, use an approved local background-removal model with weights already available. Leave the step pending if unavailable. Check edges, translucent materials and shadows against the original. Record source row, filename, before and after dimensions, status and any failures in a separate manifest. Keep original URLs intact.
