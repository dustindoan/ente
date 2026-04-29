package cmd

import (
	"github.com/ente-io/cli/pkg/model"
	"github.com/spf13/cobra"
)

var listCmd = &cobra.Command{
	Use:   "list",
	Short: "Lists files (metadata only, no downloads)",
	Long: `Lists files in the user's account by fetching only encrypted metadata from the
server and decrypting it locally. No file content is downloaded.

Output is newline-delimited JSON (one file per line) on stdout, log messages on
stderr — friendly for piping into jq, scripts, or migration tooling that needs
to know what is already in Ente without pulling photo bytes.`,
	Run: func(cmd *cobra.Command, args []string) {
		shared, _ := cmd.Flags().GetBool("shared")
		hidden, _ := cmd.Flags().GetBool("hidden")
		albums, _ := cmd.Flags().GetStringSlice("albums")
		emails, _ := cmd.Flags().GetStringSlice("emails")
		excludeAlbums, _ := cmd.Flags().GetStringSlice("exclude-albums")

		filters := model.Filter{
			ExcludeShared: !shared,
			ExcludeHidden: !hidden,
			ExcludeAlbums: excludeAlbums,
			Albums:        albums,
			Emails:        emails,
		}
		if err := ctrl.List(filters); err != nil {
			cmd.PrintErrln(err)
		}
	},
}

func init() {
	rootCmd.AddCommand(listCmd)
	listCmd.Flags().Bool("shared", true, "to exclude shared albums, pass --shared=false")
	listCmd.Flags().Bool("hidden", true, "to exclude hidden albums, pass --hidden=false")
	listCmd.Flags().StringSlice("albums", []string{}, "Comma-separated list of album names to include")
	listCmd.Flags().StringSlice("emails", []string{}, "Comma-separated list of emails to list files shared with")
	listCmd.Flags().StringSlice("exclude-albums", []string{}, "Comma-separated list of album names to exclude")
}
