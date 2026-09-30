// The brand, in one place. PROVISIONAL until Byard 0.1.
//
// Every name, line of copy and link the site shows about the project itself
// comes from here, and every colour and typeface from `brand.css` beside it.
// Changing the identity means editing these two files and the logo, nothing
// else: no page hard-codes the name, a colour or a font.

export const brand = {
	/** The product name, as it appears in the header, titles and copy. */
	name: 'Byard',
	/** One line under the name on the home page. */
	tagline: 'Native apps, drawn straight to the GPU, written in a language made for interfaces.',
	/** The meta description search engines and link previews show. */
	description:
		'Byard is a UI framework for native apps: a small typed language for views, Rust for everything else, and a renderer that goes straight to the GPU.',
	/** The logo, one file per scheme. Both are placeholders. */
	logo: {
		light: './brand/logo-light.svg',
		dark: './brand/logo-dark.svg',
		replacesTitle: false,
	},
	/** Where the source lives. */
	repository: 'https://github.com/Briany4717/byard',
	/** The name of the view language. */
	language: 'byld',
	/** The command-line tool. */
	cli: 'byard',
};
