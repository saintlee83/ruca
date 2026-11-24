terraform {
  required_version = ">= 1.10.0, < 2.0.0"
  required_providers {
    google = {
      source  = "registry.terraform.io/hashicorp/google"
      version = "= 8.12.0"
    }
  }
}

provider "google" {
  project = var.project_id
  region  = var.region
}
