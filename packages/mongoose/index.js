// Mongoose itself, the copy that the app has installed, with its everyday operations on the fast client. So it does not matter which
// files load Mongoose by this name and which by its own: both are the same.
"use strict";
require("./fast.js").speedUp(require("mongoose"));
module.exports = require("mongoose"); // (as it stands: only so does Node.js find the names for `import { Schema } from "@kalkidb/mongoose"`)
